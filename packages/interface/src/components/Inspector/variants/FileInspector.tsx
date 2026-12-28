import {t as translateMessage, getFormatLocale} from "../../../i18n";
import {LanTransfer} from '../LanTransfer';
import {
	Calendar,
	ChatCircle,
	ClockCounterClockwise,
	DotsThree,
	Eye,
	Fingerprint,
	HardDrive,
	Hash,
	Heart,
	Image,
	Info,
	MagnifyingGlass,
	MapPin,
	Paperclip,
	PaperPlaneRight,
	ShareNetwork,
	Sparkle,
	Tag as TagIcon,
	TextAa,
	Timer
} from '@phosphor-icons/react';
import {getIcon} from '@sd/assets/util';
import type {File, FileSidecar, SdPath} from '@sd/ts-client';
import {toast} from '@spacedrive/primitives';
import clsx from 'clsx';
import {LocationMap} from '../LocationMap';
import {useEffect, useMemo, useState} from 'react';
import {TagSelectorButton, tagColor} from '../../../components/Tags';
import {usePlatform} from '../../../contexts/PlatformContext';
import {useServer} from '../../../contexts/ServerContext';
import {useOptionalExplorer} from '../../../routes/explorer';
import { getContentKind, getContentKindName } from "@sd/ts-client";
import {
	getDeviceIcon,
	useLibraryMutation,
	useLibraryQuery,
	useNormalizedQuery
} from '../../../contexts/SpacedriveContext';
import {useContextMenu} from '../../../hooks/useContextMenu';
import {useExtensionKinds} from '../../../hooks/useExtensionKinds';
import {useOptionalJobsContext} from '../../JobManager/hooks/JobsContext';
import {useHotThumb} from '../../../routes/explorer/hooks/useHotThumb';
import {ActivityFeed, ChangedBy, useSpaceChanges} from '../../Activity/ActivityFeed';
import {FootageSection} from '../../Footage/FootageSection';
import {kindLabel} from '../../QuickPreview/renderers';
import {File as FileComponent} from '../../../routes/explorer/File';
import { formatBytes } from '../../../routes/explorer/utils';
import {Divider, InfoRow, Section, TabContent, Tabs, Tag} from '../Inspector';
import {useRefetchTagQueries} from '../../../hooks/useRefetchTagQueries';
import {SpaceHistorySection} from '../../Spaces/SpaceHistorySection';
import {SpaceInspectorSection} from '../../Spaces/SpaceInspectorSection';

interface FileInspectorProps {
	file: File;
}

export function FileInspector({file}: FileInspectorProps) {
	const [activeTab, setActiveTab] = useState('overview');
	const isDev = import.meta.env.DEV;

	// Extract parent directory for pathScope to enable reactive sidecar updates
	const getParentPath = (): SdPath | undefined => {
		if (!file.sd_path) return undefined;

		if ('Physical' in file.sd_path) {
			const fullPath = file.sd_path.Physical.path;
			const lastSlash = fullPath.lastIndexOf('/');
			if (lastSlash === -1) return undefined;

			return {
				Physical: {
					...file.sd_path.Physical,
					path: fullPath.substring(0, lastSlash)
				}
			};
		}

		if ('Cloud' in file.sd_path) {
			const fullPath = file.sd_path.Cloud.path;
			const lastSlash = fullPath.lastIndexOf('/');
			if (lastSlash === -1) return undefined;

			return {
				Cloud: {
					...file.sd_path.Cloud,
					path: fullPath.substring(0, lastSlash)
				}
			};
		}

		return undefined;
	};

	const fileQuery = useNormalizedQuery<{file_id: string}, File>({
		query: 'files.by_id',
		input: {file_id: file?.id || ''},
		resourceType: 'file',
		resourceId: file?.id,
		pathScope: getParentPath(),
		includeDescendants: false,
		enabled: !!file?.id
	});

	const fileData = fileQuery.data || file;
	// Activity reads journals on this device, so only a local path has any.
	const localPath =
		fileData?.is_local && 'Physical' in fileData.sd_path ? fileData.sd_path.Physical.path : null;

	const tabs = [
		{id: 'overview', get label(){return translateMessage("Overview");}, icon: Info},
		{id: 'sidecars', get label(){return translateMessage("Sidecars");}, icon: Image},
		{id: 'instances', get label(){return translateMessage("Instances");}, icon: MapPin},
		...(isDev
			? [{id: 'chat', label: 'Chat', icon: ChatCircle, badge: 3}]
			: []),
		...(localPath
			? [{id: 'activity', get label(){return translateMessage("Activity");}, icon: ClockCounterClockwise}]
			: []),
		{id: 'details', get label(){return translateMessage("More");}, icon: DotsThree}
	];

	return (
		<>
			{/* Tabs */}
			<Tabs tabs={tabs} activeTab={activeTab} onChange={setActiveTab} />

			{/* Tab Content */}
			<div className="mt-2.5 flex flex-1 flex-col overflow-hidden">
				<TabContent id="overview" activeTab={activeTab}>
					<OverviewTab file={fileData} />
				</TabContent>

				<TabContent id="sidecars" activeTab={activeTab}>
					<SidecarsTab file={fileData} />
				</TabContent>

				<TabContent id="instances" activeTab={activeTab}>
					<InstancesTab file={fileData} />
				</TabContent>

				{isDev && (
					<TabContent id="chat" activeTab={activeTab}>
						<ChatTab />
					</TabContent>
				)}

				{localPath && (
					<TabContent id="activity" activeTab={activeTab}>
						<div className="no-scrollbar mask-fade-out flex flex-col overflow-x-hidden overflow-y-scroll px-2 pb-10 pt-2">
							<ActivityFeed path={localPath} />
						</div>
					</TabContent>
				)}

				<TabContent id="details" activeTab={activeTab}>
					<DetailsTab file={fileData} />
				</TabContent>
			</div>
		</>
	);
}

// Quick Actions Component - Favorite, Share & Jobs buttons
function FileQuickActions({file}: {file: File}) {
	const platform = usePlatform();
	// Null in the pop-out inspector window, which has no explorer to overlay.
	const explorer = useOptionalExplorer();
	const [isFavorite, setIsFavorite] = useState(false); // TODO: Get from file metadata

	// The share sheet takes a path on this machine. Another device's path
	// would name a different file here, or none.
	const physicalPath =
		file.is_local && file.sd_path && 'Physical' in file.sd_path
			? file.sd_path.Physical.path
			: null;
	const canShare = !!physicalPath && !!platform.shareFiles;

	const handleFavorite = async () => {
		setIsFavorite(!isFavorite);
		// TODO: Wire up to metadata.set_favorite mutation when available
	};

	const handleShare = async () => {
		if (!physicalPath || !platform.shareFiles) {
			toast.error({
				get title(){return translateMessage("Cannot Share");},
				body: 'This file cannot be shared from its current location'
			});
			return;
		}

		try {
			await platform.shareFiles([physicalPath]);
		} catch (err) {
			console.error('Failed to share file:', err);
			toast.error({
				get title(){return translateMessage("Share Failed");},
				body: String(err)
			});
		}
	};

	return (
		<div className="flex items-center gap-1.5">
			{/* Quick Preview Button — spacebar isn't available on touch devices */}
			{explorer && (
				<button
					type="button"
					onClick={() => explorer.openQuickPreview(file.id)}
					className="border-sidebar-line/30 bg-sidebar-box/20 text-sidebar-inkDull hover:bg-sidebar-box/30 hover:text-sidebar-ink flex size-7 items-center justify-center rounded-full border transition-all active:scale-95"
					title={translateMessage("Quick Preview")}
				>
					<Eye size={14} weight="bold" />
				</button>
			)}

			{/* Favorite Button */}
			<button
				type="button"
				onClick={handleFavorite}
				className={clsx(
					'flex size-7 items-center justify-center rounded-full border transition-all active:scale-95',
					isFavorite
						? 'border-accent/30 bg-accent/20 text-accent'
						: 'border-sidebar-line/30 bg-sidebar-box/20 text-sidebar-inkDull hover:bg-sidebar-box/30 hover:text-sidebar-ink'
				)}
				title={isFavorite ? 'Remove from Favorites' : 'Add to Favorites'}
			>
				<Heart size={14} weight={isFavorite ? 'fill' : 'bold'} />
			</button>

			{/* Share Button */}
			{canShare && (
				<button
					type="button"
					onClick={handleShare}
					className="border-sidebar-line/30 bg-sidebar-box/20 text-sidebar-inkDull hover:bg-sidebar-box/30 hover:text-sidebar-ink flex size-7 items-center justify-center rounded-full border transition-all active:scale-95"
					title={translateMessage("Share")}
				>
					<ShareNetwork size={14} weight="bold" />
				</button>
			)}

		</div>
	);
}

// Media Metadata Card Component - iOS Photos style
function MediaMetadataCard({file}: {file: File}) {
	const imageData = file.image_media_data;
	const videoData = file.video_media_data;

	if (!imageData && !videoData) return null;

	// Format date/time like iOS: "Monday • Jan 19, 2026 • 08:00"
	const formatMediaDate = (dateStr: string | null | undefined) => {
		if (!dateStr) return null;
		const date = new Date(dateStr);
		const weekday = date.toLocaleDateString(getFormatLocale(), {weekday: 'long'});
		const monthDay = date.toLocaleDateString(getFormatLocale(), {
			month: 'short',
			day: 'numeric',
			year: 'numeric'
		});
		const time = date.toLocaleTimeString(getFormatLocale(), {
			hour: '2-digit',
			minute: '2-digit',
			hour12: false
		});
		return `${weekday} • ${monthDay} • ${time}`;
	};

	// Calculate megapixels
	const getMegapixels = (width: number, height: number) => {
		const mp = (width * height) / 1000000;
		return mp >= 1 ? `${mp.toFixed(1)} MP` : `${(mp * 1000).toFixed(0)} KP`;
	};

	// Get format from extension
	const getFormat = () => {
		const ext = file.extension?.toUpperCase();
		if (!ext) return null;
		// Map common extensions to display names
		const formatMap: Record<string, string> = {
			HEIC: 'HEIF',
			HEIF: 'HEIF',
			JPG: 'JPEG',
			JPEG: 'JPEG',
			PNG: 'PNG',
			WEBP: 'WebP',
			RAW: 'RAW',
			DNG: 'DNG',
			CR2: 'RAW',
			NEF: 'RAW',
			ARW: 'RAW',
			MOV: 'MOV',
			MP4: 'MP4',
			M4V: 'M4V',
			WEBM: 'WebM',
			MKV: 'MKV',
			AVI: 'AVI'
		};
		return formatMap[ext] || ext;
	};

	// Get camera display name
	const getCameraDisplay = () => {
		if (imageData?.camera_make && imageData?.camera_model) {
			return `${imageData.camera_make} ${imageData.camera_model}`;
		}
		if (imageData?.camera_model) return imageData.camera_model;
		if (imageData?.camera_make) return imageData.camera_make;
		return null;
	};

	// Get lens/camera info line (e.g., "Main Camera — 24 mm ƒ1.78")
	const getLensInfo = () => {
		const parts: string[] = [];

		if (imageData?.lens_model) {
			parts.push(imageData.lens_model);
		} else if (imageData?.focal_length) {
			// If no lens model, just show focal length
			parts.push(imageData.focal_length);
		}

		if (imageData?.aperture) {
			// Format aperture with ƒ symbol
			const aperture = imageData.aperture.replace(/^f\/?/i, 'ƒ');
			if (parts.length > 0) {
				parts[parts.length - 1] += ` ${aperture}`;
			} else {
				parts.push(aperture);
			}
		}

		return parts.length > 0 ? parts.join(' — ') : null;
	};

	// Get resolution line (e.g., "12 MP • 3024 × 4032 • 2.1 MB")
	const getResolutionLine = () => {
		const parts: string[] = [];
		const width = imageData?.width || videoData?.width;
		const height = imageData?.height || videoData?.height;

		if (width && height) {
			parts.push(getMegapixels(width, height));
			parts.push(`${width} × ${height}`);
		}

		if (file.size) {
			parts.push(formatBytes(file.size));
		}

		return parts.length > 0 ? parts.join(' • ') : null;
	};

	// Get technical specs (ISO, focal length, exposure, aperture, shutter)
	const getTechSpecs = () => {
		if (!imageData) return [];

		const specs: {label: string; value: string}[] = [];

		if (imageData.iso) {
			specs.push({label: 'ISO', value: String(imageData.iso)});
		}

		if (imageData.focal_length) {
			specs.push({label: '', value: imageData.focal_length});
		}

		// Exposure value (not typically in our data, but could be calculated)
		// For now skip this

		if (imageData.aperture) {
			const aperture = imageData.aperture.replace(/^f\/?/i, 'ƒ');
			specs.push({label: '', value: aperture});
		}

		if (imageData.shutter_speed) {
			specs.push({label: '', value: imageData.shutter_speed});
		}

		return specs;
	};

	// Get video-specific info
	const getVideoInfo = () => {
		if (!videoData) return null;

		const parts: string[] = [];

		if (videoData.codec) {
			parts.push(videoData.codec.toUpperCase());
		}

		if (videoData.fps_num && videoData.fps_den && videoData.fps_den !== 0) {
			const fps = Math.round(videoData.fps_num / videoData.fps_den);
			parts.push(`${fps} fps`);
		}

		if (videoData.bit_rate) {
			const mbps = (videoData.bit_rate / 1000000).toFixed(1);
			parts.push(`${mbps} Mbps`);
		}

		return parts.length > 0 ? parts.join(' • ') : null;
	};

	// Get duration for video
	const getDuration = () => {
		if (!videoData?.duration_seconds) return null;
		const duration = videoData.duration_seconds;
		const minutes = Math.floor(duration / 60);
		const seconds = Math.floor(duration % 60);
		return `${minutes}:${String(seconds).padStart(2, '0')}`;
	};

	const mediaDate = formatMediaDate(
		imageData?.date_taken?.toString() || videoData?.date_captured?.toString()
	);
	const cameraDisplay = getCameraDisplay();
	const format = getFormat();
	const lensInfo = getLensInfo();
	const resolutionLine = getResolutionLine();
	const techSpecs = getTechSpecs();
	const hasLocation = !!(imageData?.latitude && imageData?.longitude);
	const videoInfo = getVideoInfo();
	const duration = getDuration();
	const colorProfile = imageData?.color_profile;

	return (
		<div className="space-y-3">
			{/* Date/Time Header */}
			{mediaDate && (
				<div className="px-2">
					<div className="text-sidebar-ink text-sm font-semibold">
						{mediaDate}
					</div>
					<div className="text-sidebar-inkDull mt-0.5 flex items-center gap-1.5 text-xs">
						<Image size={12} weight="bold" />
						<span>{file.name}</span>
					</div>
				</div>
			)}

			{/* Camera Info Card */}
			{(cameraDisplay || resolutionLine || videoInfo) && (
				<div className="bg-app-box/60 border-app-line/50 mx-2 overflow-hidden rounded-xl border">
					{/* Camera Header */}
					{cameraDisplay && (
						<div className="border-app-line/30 flex items-center justify-between border-b px-3 py-2.5">
							<span className="text-sidebar-ink text-sm font-medium">
								{cameraDisplay}
							</span>
							<div className="flex items-center gap-1.5">
								{format && (
									<span className="bg-app-box border-app-line text-sidebar-inkDull rounded-md border px-1.5 py-0.5 text-[10px] font-semibold">
										{format}
									</span>
								)}
								{hasLocation && (
									<span className="text-sidebar-inkDull">
										<MapPin size={14} weight="fill" />
									</span>
								)}
							</div>
						</div>
					)}

					{/* Camera/Lens Details */}
					<div className="space-y-1 px-3 py-2.5">
						{lensInfo && (
							<div className="text-sidebar-inkDull text-xs">
								{lensInfo}
							</div>
						)}
						{resolutionLine && (
							<div className="text-sidebar-inkDull text-xs">
								{resolutionLine}
							</div>
						)}
						{videoInfo && (
							<div className="text-sidebar-inkDull text-xs">
								{videoInfo}
							</div>
						)}
						{duration && (
							<div className="text-sidebar-inkDull flex items-center gap-1 text-xs">
								<Timer size={12} weight="bold" />
								<span>{duration}</span>
							</div>
						)}
					</div>

					{/* Technical Specs Row */}
					{techSpecs.length > 0 && (
						<div className="border-app-line/30 flex items-center justify-between border-t px-3 py-2">
							{techSpecs.map((spec) => (
								<div
									key={`${spec.label}-${spec.value}`}
									className="text-sidebar-inkDull text-center text-[11px]"
								>
									{spec.label && (
										<span className="mr-0.5 font-medium">
											{spec.label}
										</span>
									)}
									<span>{spec.value}</span>
								</div>
							))}
							{colorProfile && (
								<span className="bg-app-box border-app-line text-sidebar-inkDull rounded-md border px-1.5 py-0.5 text-[10px] font-medium uppercase">
									{colorProfile}
								</span>
							)}
						</div>
					)}
				</div>
			)}

			{/* Location Map */}
			{hasLocation && imageData && imageData.latitude && imageData.longitude && (
				<LocationMap
					latitude={imageData.latitude}
					longitude={imageData.longitude}
					className="bg-app-box/60 border-app-line/50 mx-2 overflow-hidden rounded-xl border"
				/>
			)}
		</div>
	);
}

/** Decimal degrees to five places, about a metre, signed by hemisphere. */
function formatCoordinates(latitude: number, longitude: number) {
	const lat = `${Math.abs(latitude).toFixed(5)}° ${latitude < 0 ? 'S' : 'N'}`;
	const lon = `${Math.abs(longitude).toFixed(5)}° ${longitude < 0 ? 'W' : 'E'}`;
	return `${lat}, ${lon}`;
}

function OverviewTab({file}: {file: File}) {
	const formatDate = (dateStr: string) => {
		const date = new Date(dateStr);
		return date.toLocaleDateString(getFormatLocale(), {
			month: 'short',
			day: 'numeric',
			year: 'numeric'
		});
	};
	// A capture time is a moment, not a day: the clock tells two frames apart.
	const formatDateTime = (dateStr: string) =>
		new Date(dateStr).toLocaleString(getFormatLocale(), {
			month: 'short',
			day: 'numeric',
			year: 'numeric',
			hour: '2-digit',
			minute: '2-digit'
		});

	// Tag mutations — refetch queries on success to update the UI
	const refetchTagQueries = useRefetchTagQueries();
	const applyTag = useLibraryMutation('tags.apply', { onSuccess: refetchTagQueries });
	const unapplyTag = useLibraryMutation('tags.unapply', { onSuccess: refetchTagQueries });

	// Check content kind for available actions
	const isImage = getContentKind(file) === 'image';
	const isVideo = getContentKind(file) === 'video';
	const isAudio = getContentKind(file) === 'audio';
	const hasText = file?.content_identity?.text_content;

	// An extension kind shows its display name while the extension is
	// loaded and its stored id after; a built-in kind shows its own name.
	const contentKind = getContentKind(file);
	const extensionKinds = useExtensionKinds();
	const fileKind =
		contentKind && contentKind !== 'unknown'
			? kindLabel(file, extensionKinds)
			: file.kind === 'File'
				? file.extension || 'File'
				: file.kind;

	return (
		<div className="no-scrollbar mask-fade-out flex flex-col space-y-5 overflow-x-hidden overflow-y-scroll pb-10">
			{/* Thumbnail */}
			<div className="flex w-full justify-center px-4">
				<FileComponent.Thumb
					file={file}
					size={200}
					iconScale={0.6}
					className="w-full max-w-full"
				/>
			</div>

			{/* File name & Quick Actions */}
			<div className="px-2">
				<h4 className="text-sidebar-ink truncate text-center text-sm font-semibold">
					{file.name}
					{file.extension ? `.${file.extension}` : ''}
				</h4>
				<p className="text-sidebar-inkDull mt-1 text-center text-xs">
					{fileKind}
				</p>
				{/* Quick Actions - Favorite, Share & Jobs */}
				<div className="mt-2.5">
					<FileQuickActions file={file} />
				</div>
			</div>

			{/* Media Metadata Card - iOS Photos style */}
			{(isImage || isVideo) &&
				(file.image_media_data || file.video_media_data) && (
					<>
						<Divider />
						<MediaMetadataCard file={file} />
					</>
				)}

			<Divider />

			{/* Details */}
			<Section title={translateMessage("Details")} icon={Info}>
				<InfoRow label={translateMessage("Size")} value={formatBytes(file.size)} />
				{file.kind === 'File' && file.extension && (
					<InfoRow label={translateMessage("Extension")} value={file.extension} />
				)}
				<InfoRow label={translateMessage("Kind")} value={fileKind} />
			</Section>

			<SpaceInspectorSection file={file} />

			{/* Dates */}
			<Section title={translateMessage("Dates")} icon={Calendar}>
				{/* Show capture date for media files */}
				{file.video_media_data?.date_captured && (
					<InfoRow
						label={translateMessage("Captured")}
						value={formatDate(file.video_media_data.date_captured)}
					/>
				)}
				{file.image_media_data?.date_taken && (
					<InfoRow
						label={translateMessage("Taken")}
						value={formatDateTime(file.image_media_data.date_taken)}
					/>
				)}
				<InfoRow label={translateMessage("Created")} value={formatDate(file.created_at)} />
				<InfoRow
					label={translateMessage("Modified")}
					value={formatDate(file.modified_at)}
				/>
				{file.is_local && 'Physical' in file.sd_path && (
					<ChangedByRow path={file.sd_path.Physical.path} />
				)}
				{file.accessed_at && (
					<InfoRow
						label={translateMessage("Accessed")}
						value={formatDate(file.accessed_at)}
					/>
				)}
			</Section>

			<SpaceHistorySection file={file} />

			{/* Image Metadata */}
			{file.image_media_data && (
				<Section title={translateMessage("Image Info")} icon={Image}>
					{file.image_media_data.width && file.image_media_data.height && (
						<InfoRow
							label={translateMessage("Dimensions")}
							value={`${file.image_media_data.width} × ${file.image_media_data.height}`}
						/>
					)}
					{file.image_media_data.latitude != null &&
						file.image_media_data.longitude != null && (
							<InfoRow
								label={translateMessage("Location")}
								value={formatCoordinates(
									file.image_media_data.latitude,
									file.image_media_data.longitude
								)}
							/>
						)}
					{file.image_media_data.camera_make && (
						<InfoRow
							label={translateMessage("Camera")}
							value={`${file.image_media_data.camera_make} ${file.image_media_data.camera_model || ''}`}
						/>
					)}
					{file.image_media_data.lens_model && (
						<InfoRow
							label={translateMessage("Lens")}
							value={file.image_media_data.lens_model}
						/>
					)}
					{file.image_media_data.iso && (
						<InfoRow
							label="ISO"
							value={String(file.image_media_data.iso)}
						/>
					)}
					{file.image_media_data.focal_length && (
						<InfoRow
							label={translateMessage("Focal Length")}
							value={file.image_media_data.focal_length}
						/>
					)}
					{file.image_media_data.aperture && (
						<InfoRow
							label={translateMessage("Aperture")}
							value={file.image_media_data.aperture}
						/>
					)}
					{file.image_media_data.shutter_speed && (
						<InfoRow
							label={translateMessage("Shutter Speed")}
							value={file.image_media_data.shutter_speed}
						/>
					)}
				</Section>
			)}

			{/* Video Metadata */}
			{file.video_media_data && (
				<Section title={translateMessage("Video Info")} icon={Image}>
					{file.video_media_data.width != null && file.video_media_data.height != null && (
						<InfoRow
							label={translateMessage("Resolution")}
							value={`${file.video_media_data.width} × ${file.video_media_data.height}`}
						/>
					)}
					{file.video_media_data.duration_seconds && (
						<InfoRow
							label={translateMessage("Duration")}
							value={`${Math.floor(file.video_media_data.duration_seconds / 60)}:${String(Math.floor(file.video_media_data.duration_seconds % 60)).padStart(2, '0')}`}
						/>
					)}
					{file.video_media_data.codec && (
						<InfoRow
							label={translateMessage("Codec")}
							value={file.video_media_data.codec}
						/>
					)}
					{file.video_media_data.bit_rate && (
						<InfoRow
							label={translateMessage("Bitrate")}
							value={`${Math.round(file.video_media_data.bit_rate / 1000000)} Mbps`}
						/>
					)}
					{file.video_media_data.fps_num &&
						file.video_media_data.fps_den &&
						file.video_media_data.fps_den !== 0 && (
							<InfoRow
								label={translateMessage("Frame Rate")}
								value={`${Math.round((file.video_media_data.fps_num / file.video_media_data.fps_den) * 100) / 100} fps`}
							/>
						)}
					{file.video_media_data.audio_codec && (
						<InfoRow
							label={translateMessage("Audio")}
							value={`${file.video_media_data.audio_codec} · ${file.video_media_data.audio_channels || ''}`}
						/>
					)}
				</Section>
			)}

			{/* Audio Metadata */}
			{file.audio_media_data && (
				<Section title={translateMessage("Audio Info")} icon={Image}>
					{file.audio_media_data.artist && (
						<InfoRow
							label={translateMessage("Artist")}
							value={file.audio_media_data.artist}
						/>
					)}
					{file.audio_media_data.album && (
						<InfoRow
							label={translateMessage("Album")}
							value={file.audio_media_data.album}
						/>
					)}
					{file.audio_media_data.title && (
						<InfoRow
							label={translateMessage("Title")}
							value={file.audio_media_data.title}
						/>
					)}
					{file.audio_media_data.duration_seconds && (
						<InfoRow
							label={translateMessage("Duration")}
							value={`${Math.floor(file.audio_media_data.duration_seconds / 60)}:${String(Math.floor(file.audio_media_data.duration_seconds % 60)).padStart(2, '0')}`}
						/>
					)}
					{file.audio_media_data.codec && (
						<InfoRow
							label={translateMessage("Codec")}
							value={file.audio_media_data.codec}
						/>
					)}
					{file.audio_media_data.bit_rate && (
						<InfoRow
							label={translateMessage("Bitrate")}
							value={`${Math.round(file.audio_media_data.bit_rate / 1000)} kbps`}
						/>
					)}
					{file.audio_media_data.genre && (
						<InfoRow
							label={translateMessage("Genre")}
							value={file.audio_media_data.genre}
						/>
					)}
					{file.audio_media_data.year && (
						<InfoRow
							label={translateMessage("Year")}
							value={String(file.audio_media_data.year)}
						/>
					)}
				</Section>
			)}

			{/* Storage */}
			<Section title={translateMessage("Storage")} icon={HardDrive}>
                <LanTransfer key={file.id} file={file} />
				<InfoRow
					label={translateMessage("Path")}
					value={
						'Physical' in file.sd_path
							? String(file.sd_path.Physical.path)
							: 'Cloud' in file.sd_path
								? String(file.sd_path.Cloud.path)
								: 'Content'
					}
				/>
				<InfoRow label={translateMessage("Local")} value={file.is_local ? 'Yes' : 'No'} />
			</Section>

			{/* Tags */}
			<Section title={translateMessage("Tags")} icon={TagIcon}>
				<div className="flex flex-wrap gap-1.5">
						{file.tags &&
							file.tags.length > 0 &&
							file.tags.map((tag) => (
								<Tag
									key={tag.id}
									color={tagColor(tag)}
									size="sm"
									onRemove={async () => {
										try {
									await unapplyTag.mutateAsync({
											// Removing from this file's pill means this copy;
											// a record-scoped removal leaves other copies of
											// the bytes tagged.
											targets: { type: 'File', ids: [file.id] },
											tag_ids: [tag.id],
										});
									} catch (err) {
										console.error('Failed to remove tag:', err);
										toast.error(`Failed to remove tag: ${err}`);
									}
									}}
								>
									{tag.name}
								</Tag>
							))}

						{/* Add Tag Button */}
						<TagSelectorButton
							onSelect={async (tag) => {
								await applyTag.mutateAsync({
									targets: file.content_identity?.uuid
										? {
												type: 'Content',
												ids: [file.content_identity.uuid]
											}
										: {
												type: 'File',
												ids: [file.id]
											},
									tag_ids: [tag.id]
								});
							}}
							contextTags={file.tags || []}
							fileId={file.id}
							contentId={file.content_identity?.uuid}
							trigger={
								<button className="bg-app-box hover:bg-app-hover border-app-line text-ink-dull hover:text-ink rounded-full border px-2 py-0.5 text-xs font-medium transition-colors">
									+ Add tags
								</button>
							}
						/>
				</div>
			</Section>

			<FootageSection file={file} />

			{/* Extracted text, when something has produced it */}
			{(isImage || isVideo || isAudio) && (
				<Section title={translateMessage("AI Processing")} icon={Sparkle}>
					<div className="flex flex-col gap-2">
						{/* Show extracted text if available */}
						{hasText && (
							<div className="bg-app-box/40 border-app-line/50 mt-2 rounded-lg border p-3">
								<div className="mb-2 flex items-center gap-2">
									<span className="text-accent">
										<TextAa size={16} weight="bold" />
									</span>
									<span className="text-sidebar-ink text-xs font-medium">
										{translateMessage("Extracted Text")}</span>
								</div>
								<pre className="text-sidebar-inkDull no-scrollbar max-h-40 overflow-y-auto whitespace-pre-wrap text-xs">
									{file.content_identity?.text_content}
								</pre>
							</div>
						)}
					</div>
				</Section>
			)}
		</div>
	);
}

function SidecarsTab({file}: {file: File}) {
	const sidecars = useLibraryQuery(
		{type: 'files.sidecars', input: {path: file.sd_path}},
		{enabled: file.is_local}
	);
	const list = sidecars.data?.sidecars ?? [];
	const contentUuid = sidecars.data?.content_uuid ?? null;

	// A job that finished may have written sidecars this list does not have.
	const jobs = useOptionalJobsContext()?.jobs;
	const finishedJobs = useMemo(
		() =>
			(jobs ?? [])
				.filter((job) => !ACTIVE_JOB_STATES.has(job.status))
				.map((job) => job.id)
				.join(),
		[jobs]
	);
	const refetch = sidecars.refetch;
	useEffect(() => {
		if (file.is_local && finishedJobs) void refetch();
	}, [finishedJobs, file.is_local, refetch]);

	const empty = !file.is_local
		? 'Sidecars are kept on the device that holds this file'
		: sidecars.isLoading
			? 'Loading sidecars'
			: sidecars.isError
				? 'Could not read this file\'s sidecars'
				: 'No sidecars generated yet';

	return (
		<div className="no-scrollbar mask-fade-out flex flex-col space-y-4 overflow-x-hidden overflow-y-scroll px-2 pb-10 pt-2">
			<p className="text-sidebar-inkDull text-xs">
				{translateMessage("Derivative files and associated content generated by Spacedrive")}</p>

			{list.length === 0 ? (
				<div className="text-sidebar-inkDull flex items-center justify-center py-8 text-xs">
					{empty}
				</div>
			) : (
				<div className="space-y-2">
					{list.map((sidecar) => (
						<SidecarItem
							key={`${sidecar.kind}:${sidecar.path}`}
							file={file}
							sidecar={sidecar}
							contentUuid={contentUuid}
						/>
					))}
				</div>
			)}
		</div>
	);
}

const PREVIEW_FORMATS = ['webp', 'jpg', 'jpeg', 'png'];
const ACTIVE_JOB_STATES = new Set(['queued', 'running', 'paused']);

function SidecarItem({
	file,
	sidecar,
	contentUuid
}: {
	file: File;
	sidecar: FileSidecar;
	contentUuid: string | null;
}) {
	const platform = usePlatform();
	const {buildSidecarUrl, buildHotThumbstripUrl} = useServer();
	// The tile may sit only in the source's sidecars, which the hot-thumb
	// route cannot serve; asking for it restores the cache from there.
	const hotThumb = useHotThumb(
		file.sd_path,
		sidecar.address.type === 'thumbnail'
	);

	const previewUrl = (() => {
		if (!PREVIEW_FORMATS.includes(sidecar.format)) return null;
		const address = sidecar.address;
		switch (address.type) {
			case 'thumbnail':
				return hotThumb.url;
			case 'thumbstrip':
				return buildHotThumbstripUrl(
					address.thumbstrip.source_id,
					address.thumbstrip.uuid,
					address.thumbstrip.version
				);
			case 'content':
				return contentUuid
					? buildSidecarUrl(
							contentUuid,
							sidecar.kind,
							sidecar.variant,
							sidecar.format,
							address.version
						)
					: null;
			default:
				return null;
		}
	})();
	const [failedPreview, setFailedPreview] = useState<string | null>(null);
	const showPreview = !!previewUrl && previewUrl !== failedPreview;

	const icon = (() => {
		if (sidecar.format === 'ply') return getIcon('Mesh', true);
		if (['txt', 'srt', 'vtt', 'json'].includes(sidecar.format))
			return getIcon('Text', true);
		if (['mp4', 'mov'].includes(sidecar.format)) return getIcon('Video', true);
		if (sidecar.format === 'wav') return getIcon('Audio', true);
		if (PREVIEW_FORMATS.includes(sidecar.format)) return getIcon('Image', true);
		return getIcon('Document', true);
	})();

	const contextMenu = useContextMenu({
		items: [
			{
				icon: MagnifyingGlass,
				get label(){return translateMessage("Show in Finder");},
				onClick: async () => {
					try {
						await platform.revealFile?.(sidecar.path);
					} catch (err) {
						console.error('Failed to reveal sidecar:', err);
					}
				},
				condition: () => !!platform.revealFile
			}
		]
	});

	const handleContextMenu = async (e: React.MouseEvent) => {
		e.preventDefault();
		e.stopPropagation();
		await contextMenu.show(e);
	};

	return (
		<div
			onContextMenu={handleContextMenu}
			className="bg-app-box/40 border-app-line/50 hover:bg-app-box/60 flex cursor-default items-start gap-3 rounded-lg border p-2.5 transition-colors"
		>
			<div className="bg-app-box border-app-line flex size-12 shrink-0 items-center justify-center overflow-hidden rounded border">
				{showPreview ? (
					<img
						src={previewUrl}
						alt={`${sidecar.kind} ${sidecar.variant} preview`}
						className="h-full w-full object-cover"
						onError={() => setFailedPreview(previewUrl)}
					/>
				) : (
					<img src={icon} alt="" className="size-6 object-contain" />
				)}
			</div>

			<div className="min-w-0 flex-1">
				<div className="text-sidebar-ink text-xs font-medium">
					{sidecar.kind}
				</div>
				<div className="text-sidebar-inkDull truncate text-[11px]">
					{sidecar.variant} ·{' '}
					{sidecar.size != null ? formatBytes(sidecar.size) : 'in cache'}
				</div>
				<div className="text-sidebar-inkDull/70 mt-0.5 truncate text-[10px]">
					{sidecar.format.toUpperCase()} ·{' '}
					{sidecar.producer === 'core' ? 'Spacedrive' : sidecar.producer}
				</div>
			</div>
		</div>
	);
}

function InstancesTab({file}: {file: File}) {
	// Query for alternate instances with full File data
	const instancesQuery = useNormalizedQuery<
		{entry_uuid: string},
		{instances: File[]; total_count: number}
	>({
		query: 'files.alternate_instances',
		input: {entry_uuid: file?.id || ''},
		resourceType: 'file',
		enabled: !!file?.id && !!file?.content_identity
	});

	const instances = (instancesQuery.data as {instances: File[]; total_count: number} | undefined)?.instances || [];

	// Query devices to get proper names and icons
	const devicesQuery = useNormalizedQuery<any, any[]>({
		query: 'devices.list',
		input: {
			include_offline: true,
			include_details: false,
			show_paired: true
		},
		resourceType: 'device'
	});

	const devices = devicesQuery.data || [];

	// Group instances by device_slug
	const instancesByDevice = instances.reduce(
		(acc, instance) => {
			let deviceSlug = 'unknown';
			if ('Physical' in instance.sd_path) {
				deviceSlug = instance.sd_path.Physical.device_slug;
			} else if ('Cloud' in instance.sd_path) {
				deviceSlug = 'cloud';
			}

			if (!acc[deviceSlug]) {
				acc[deviceSlug] = [];
			}
			acc[deviceSlug].push(instance);
			return acc;
		},
		{} as Record<string, File[]>
	);

	const getDeviceName = (deviceSlug: string) => {
		const device = devices.find((d) => d.slug === deviceSlug);
		return device?.name || deviceSlug;
	};

	const getDeviceInfo = (deviceSlug: string) => {
		return devices.find((d) => d.slug === deviceSlug);
	};

	if (instancesQuery.isLoading) {
		return (
			<div className="text-sidebar-inkDull flex items-center justify-center py-8 text-xs">
				{translateMessage("Loading instances...")}</div>
		);
	}

	if (!file.content_identity) {
		return (
			<div className="no-scrollbar mask-fade-out flex flex-col space-y-4 overflow-x-hidden overflow-y-scroll px-2 pb-10 pt-2">
				<p className="text-sidebar-inkDull text-xs">
					This file has not been content-hashed yet. Instances will
					appear after indexing completes.
				</p>
			</div>
		);
	}

	return (
		<div className="no-scrollbar mask-fade-out flex flex-col space-y-5 overflow-x-hidden overflow-y-scroll px-2 pb-10 pt-2">
			<p className="text-sidebar-inkDull text-xs">
				{translateMessage("All copies of this file across your devices and sources")}</p>

			{instances.length === 0 || instances.length === 1 ? (
				<div className="text-sidebar-inkDull flex items-center justify-center py-8 text-xs">
					{translateMessage("No alternate instances found")}</div>
			) : (
				<div className="space-y-4">
					{Object.entries(instancesByDevice).map(
						([deviceSlug, deviceInstances]: [string, File[]]) => {
							const deviceInfo = getDeviceInfo(deviceSlug);
							const deviceName = getDeviceName(deviceSlug);

							return (
								<div key={deviceSlug} className="space-y-1">
									{/* Device Header */}
									<div className="flex items-center gap-2 px-2">
										<img
											src={getDeviceIcon(deviceInfo)}
											className="size-4 shrink-0"
											alt=""
										/>
										<span className="text-sidebar-ink text-xs font-semibold">
											{deviceName}
										</span>
										<div className="flex-1" />
										<div className="bg-app-box border-app-line text-sidebar-inkDull flex size-5 items-center justify-center rounded-full border text-[10px] font-semibold">
											{deviceInstances.length}
										</div>
									</div>

									{/* List of instances */}
									<div className="space-y-0.5">
										{deviceInstances.map((instance, i) => (
											<InstanceRow
												key={i}
												instance={instance}
											/>
										))}
									</div>
								</div>
							);
						}
					)}
				</div>
			)}
		</div>
	);
}

function InstanceRow({instance}: {instance: File}) {
	const getPathDisplay = (sdPath: typeof instance.sd_path) => {
		if ('Physical' in sdPath) {
			return sdPath.Physical.path;
		} else if ('Cloud' in sdPath) {
			return sdPath.Cloud.path;
		} else {
			return 'Content';
		}
	};

	const formatDate = (dateStr: string) => {
		const date = new Date(dateStr);
		return date.toLocaleDateString(getFormatLocale(), {
			month: 'short',
			day: 'numeric'
		});
	};

	return (
		<div
			className="hover:bg-app-box/40 flex cursor-default items-center gap-2 rounded-md px-2 py-1.5 transition-colors"
			title={getPathDisplay(instance.sd_path)}
		>
			{/* Thumbnail */}
			<div className="flex-shrink-0 [&_*]:!rounded-[3px]">
				<FileComponent.Thumb file={instance} size={20} />
			</div>

			{/* File info */}
			<div className="flex min-w-0 flex-1 items-center gap-2">
				<span className="text-sidebar-ink truncate text-xs">
					{instance.name}
					{instance.extension && `.${instance.extension}`}
				</span>
			</div>

			{/* Metadata */}
			<div className="flex shrink-0 items-center gap-2">
				{/* Tags */}
				{instance.tags && instance.tags.length > 0 && (
					<div
						className="flex items-center gap-0.5"
						title={instance.tags
							.map((t) => t.name)
							.join(', ')}
					>
						{instance.tags.slice(0, 3).map((tag) => (
							<div
								key={tag.id}
								className="size-1.5 rounded-full"
								style={{
									backgroundColor: tagColor(tag)
								}}
							/>
						))}
						{instance.tags.length > 3 && (
							<span className="text-ink-faint text-[9px] font-medium">
								+{instance.tags.length - 3}
							</span>
						)}
					</div>
				)}

				{/* Modified date */}
				<span className="text-sidebar-inkDull text-[10px]">
					{formatDate(instance.modified_at)}
				</span>

				{/* Size */}
				<span className="text-sidebar-inkDull min-w-[50px] text-right text-[10px]">
					{formatBytes(instance.size)}
				</span>

				{/* Local indicator */}
				<div
					className={clsx(
						'size-1.5 rounded-full',
						instance.is_local
							? 'bg-accent'
							: 'bg-sidebar-inkDull/40'
					)}
					title={instance.is_local ? 'Available locally' : 'Remote'}
				/>
			</div>
		</div>
	);
}

function ChatTab() {
	const [message, setMessage] = useState('');

	const messages = [
		{
			id: 1,
			sender: 'Sarah',
			avatar: 'S',
			content: 'Can you check if this photo is also on the NAS?',
			time: '2:34 PM',
			isUser: false
		},
		{
			id: 2,
			sender: 'You',
			avatar: 'J',
			content: "Yeah, it's synced. Shows 3 instances across devices.",
			time: '2:35 PM',
			isUser: true
		},
		{
			id: 3,
			sender: 'AI Assistant',
			avatar: '',
			content:
				'I found 2 similar photos in your library from the same location. Would you like me to create a collection?',
			time: '2:36 PM',
			isUser: false,
			isAI: true,
			unread: true
		},
		{
			id: 4,
			sender: 'Sarah',
			avatar: 'S',
			content: 'Perfect, thanks! Can you share the collection with me?',
			time: '2:37 PM',
			isUser: false,
			unread: true
		},
		{
			id: 5,
			sender: 'Alex',
			avatar: 'A',
			content: 'I just tagged this as Summer 2025 btw',
			time: '2:38 PM',
			isUser: false,
			unread: true
		}
	];

	return (
		<div className="flex h-full flex-col">
			{/* Messages */}
			<div className="flex-1 space-y-3 overflow-y-auto px-2 pt-2">
				{messages.map((msg) => (
					<div
						key={msg.id}
						className={clsx(
							'flex gap-2',
							msg.isUser ? 'flex-row-reverse' : 'flex-row'
						)}
					>
						{/* Avatar */}
						<div
							className={clsx(
								'flex size-6 shrink-0 items-center justify-center rounded-full text-[10px] font-bold',
								msg.isAI
									? 'bg-accent/20 text-accent'
									: msg.isUser
										? 'bg-sidebar-selected text-sidebar-ink'
										: 'bg-app-box text-sidebar-inkDull'
							)}
						>
							{msg.avatar}
						</div>

						{/* Message bubble */}
						<div
							className={clsx(
								'flex max-w-[75%] flex-col',
								msg.isUser ? 'items-end' : 'items-start'
							)}
						>
							<div
								className={clsx(
									'rounded-lg px-2.5 py-1.5',
									msg.isAI
										? 'bg-accent/10 border-accent/20 border'
										: msg.isUser
											? 'bg-sidebar-selected/60'
											: 'bg-app-box/60',
									msg.unread && 'ring-accent/50 ring-1'
								)}
							>
								{!msg.isUser && (
									<div
										className={clsx(
											'mb-0.5 text-[10px] font-semibold',
											msg.isAI
												? 'text-accent'
												: 'text-sidebar-inkDull'
										)}
									>
										{msg.sender}
									</div>
								)}
								<p className="text-sidebar-ink text-xs leading-relaxed">
									{msg.content}
								</p>
							</div>
							<span className="text-sidebar-inkDull mt-0.5 px-1 text-[10px]">
								{msg.time}
							</span>
						</div>
					</div>
				))}
			</div>

			{/* Input */}
			<div className="border-sidebar-line space-y-2 border-t p-2">
				<div className="flex items-end gap-1.5">
					<button
						className="hover:bg-sidebar-selected text-sidebar-inkDull hover:text-sidebar-ink rounded-lg p-1.5 transition-colors"
						title={translateMessage("Attach file")}
					>
						<Paperclip size={4} weight="bold" />
					</button>

					<div className="bg-app-box border-app-line flex flex-1 items-center gap-1.5 rounded-lg border px-2 py-1.5">
						<input
							type="text"
							value={message}
							onChange={(e) => setMessage(e.target.value)}
							placeholder="Type a message..."
							className="text-sidebar-ink placeholder:text-sidebar-inkDull flex-1 bg-transparent text-xs outline-none"
						/>
					</div>

					<button
						className="bg-accent hover:bg-accent/90 rounded-lg p-1.5 text-white transition-colors"
						title={translateMessage("Send message")}
					>
						<PaperPlaneRight size={4} weight="bold" />
					</button>
				</div>

				<div className="flex gap-1">
					<button className="text-sidebar-inkDull hover:text-sidebar-ink bg-app-box/40 hover:bg-app-box/60 flex items-center gap-1 rounded-md px-2 py-1 text-[10px] font-medium transition-colors">
						<Sparkle size={3} weight="bold" />
						Ask AI
					</button>
					<button className="text-sidebar-inkDull hover:text-sidebar-ink bg-app-box/40 hover:bg-app-box/60 rounded-md px-2 py-1 text-[10px] font-medium transition-colors">
						Share File
					</button>
					<button className="text-sidebar-inkDull hover:text-sidebar-ink bg-app-box/40 hover:bg-app-box/60 rounded-md px-2 py-1 text-[10px] font-medium transition-colors">
						Create Task
					</button>
				</div>
			</div>
		</div>
	);
}

function ChangedByRow({path}: {path: string}) {
	const latest = useSpaceChanges(path, 1).changes[0];
	if (!latest) return null;
	return <InfoRow label={translateMessage("Changed by")} value={<ChangedBy change={latest} />} />;
}

function DetailsTab({file}: {file: File}) {
	return (
		<div className="no-scrollbar mask-fade-out flex flex-col space-y-5 overflow-x-hidden overflow-y-scroll pb-10">
			{/* Content Identity */}
			{file.content_identity && (
				<Section title={translateMessage("Content Identity")} icon={Fingerprint}>
					<InfoRow
						label={translateMessage("Content Hash")}
						value={
							String(file.content_identity.content_hash).slice(
								0,
								16
							) + '...'
						}
						mono
					/>
					{file.content_identity.integrity_hash && (
						<InfoRow
							label={translateMessage("Integrity Hash")}
							value={
								String(
									file.content_identity.integrity_hash
								).slice(0, 16) + '...'
							}
							mono
						/>
					)}
					{file.content_identity.mime_type_id !== null && (
						<InfoRow
							label={translateMessage("MIME Type ID")}
							value={String(file.content_identity.mime_type_id)}
						/>
					)}
				</Section>
			)}

			{/* Metadata */}
			<Section title={translateMessage("Metadata")} icon={Hash}>
				<InfoRow
					label={translateMessage("File ID")}
					value={String(file.id).slice(0, 8) + '...'}
					mono
				/>
				<InfoRow
					label={translateMessage("Content Kind")}
					value={String(file.content_kind || 'Unknown')}
				/>
				{file.content_kind_name && (
					<InfoRow label={translateMessage("Kind Name")} value={getContentKindName(file)} mono />
				)}
				{file.extension && (
					<InfoRow label={translateMessage("Extension")} value={String(file.extension)} />
				)}
			</Section>

			{/* System */}
			<Section title={translateMessage("System")} icon={DotsThree}>
				<InfoRow label={translateMessage("Entry Kind")} value={file.kind} />
				<InfoRow label={translateMessage("Local")} value={file.is_local ? 'Yes' : 'No'} />
				<InfoRow
					label={translateMessage("Instances")}
					value={String((file.alternate_paths?.length || 0) + 1)}
				/>
			</Section>
		</div>
	);
}
