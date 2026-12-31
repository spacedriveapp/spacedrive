import {t as translateMessage} from "../../i18n";
import {
	ArrowDown,
	ArrowUp,
	DotsThree,
	EyeSlash,
	Lock
} from '@phosphor-icons/react';
import type {SourceInfo, Volume} from '@sd/ts-client';
import {CircleButton} from '@spacedrive/primitives';
import {motion} from 'framer-motion';
import {useEffect, useState} from 'react';
import {useVolumeContextMenu} from '../../components/Sidebar/hooks/useVolumeContextMenu';
import {useSpacedriveClient} from '../../contexts/SpacedriveContext';
import {useVolumeIndexingStore} from '../../stores/volumeIndexingStore';
import {formatRelativeTime} from '../explorer/utils';
import {formatBytes, getVolumeIcon} from './DevicePanel';

function getDiskTypeLabel(diskType: string): string {
	return diskType === 'SSD' ? 'SSD' : diskType === 'HDD' ? 'HDD' : diskType;
}

interface VolumeBarProps {
	volume: Volume;
	/** The library's sources on this volume. */
	sources: SourceInfo[];
	/** Whether the volume is on this device, where its actions run. */
	isLocal: boolean;
	index: number;
}

interface IndexingProgress {
	filesIndexed: number;
	bytesIndexed: number;
	percentage: number;
	rate: number;
}

export function VolumeBar({volume, sources, isLocal, index}: VolumeBarProps) {
	const [indexingProgress, setIndexingProgress] =
		useState<IndexingProgress | null>(null);
	const client = useSpacedriveClient();

	const contextMenu = useVolumeContextMenu({volume: volume as any});

	// What the volume's sources held at their last completed pass, which is
	// what keeps the files badge after an indexing job's live progress ends.
	const sourceItemCount = sources.reduce(
		(total, source) => total + source.item_count,
		0
	);
	const indexedCount =
		volume.total_files ?? (sourceItemCount > 0 ? sourceItemCount : null);

	// Subscribe to job events for this volume
	useEffect(() => {
		if (!client) return;

		let unsubscribe: (() => void) | undefined;
		let isCancelled = false;

		const handleEvent = (event: any) => {
			const eventType = Object.keys(event)[0];

			// Client-side filter: only handle job events
			if (
				![
					'JobProgress',
					'JobCompleted',
					'JobFailed',
					'JobCancelled'
				].includes(eventType)
			) {
				return; // Skip unwanted events
			}

			if ('JobProgress' in event) {
				const progressData = event.JobProgress;
				if (!progressData) return;

				// Read the current job ID from store (avoids stale closure)
				const currentJobId = useVolumeIndexingStore
					.getState()
					.getJobId(volume.fingerprint);

				// Only handle progress for this volume's job
				if (progressData.job_id !== currentJobId) return;

				const generic = progressData.generic_progress;
				if (!generic) return;

				setIndexingProgress({
					filesIndexed: generic.completion?.completed || 0,
					bytesIndexed: generic.completion?.bytes_completed || 0,
					percentage: generic.percentage || 0,
					rate: generic.performance?.rate || 0
				});
			} else if (
				'JobCompleted' in event ||
				'JobFailed' in event ||
				'JobCancelled' in event
			) {
				const eventJobId =
					event.JobCompleted?.job_id ||
					event.JobFailed?.job_id ||
					event.JobCancelled?.job_id;

				const currentJobId = useVolumeIndexingStore
					.getState()
					.getJobId(volume.fingerprint);

				if (eventJobId === currentJobId) {
					setIndexingProgress(null);
				}
			}
		};

		const filter = {
			event_types: [
				'JobProgress',
				'JobCompleted',
				'JobFailed',
				'JobCancelled'
			],
			// Ensure unique subscription key to prevent multiplexing with resource subscriptions
			resource_type: undefined,
			path_scope: undefined,
			library_id: undefined
		};

		client.subscribeFiltered(filter, handleEvent).then((unsub) => {
			if (isCancelled) {
				unsub();
			} else {
				unsubscribe = unsub;
			}
		});

		return () => {
			isCancelled = true;
			unsubscribe?.();
		};
	}, [client, volume.fingerprint]);

	if (!volume.total_capacity) {
		return null;
	}

	const totalCapacity = volume.total_capacity;
	const availableBytes = volume.available_space || 0;
	const usedBytes = totalCapacity - availableBytes;

	// The duplicate fraction is computed entirely in the store's apparent
	// bytes, then drawn as that share of the used bar. Filesystem compression
	// makes apparent and allocated bytes disagree (a compressed dataset's
	// files sum to more than the blocks they occupy), so comparing the two
	// directly hides real duplication. A volume nothing has indexed shows
	// plain usage rather than an estimate.
	const duplicateFraction =
		volume.unique_bytes != null && volume.indexed_bytes != null && volume.indexed_bytes > 0
			? Math.max(0, (volume.indexed_bytes - volume.unique_bytes) / volume.indexed_bytes)
			: 0;
	const duplicateBytes = Math.floor(usedBytes * duplicateFraction);
	const uniqueBytes = usedBytes - duplicateBytes;

	const uniquePercent = (uniqueBytes / totalCapacity) * 100;
	const duplicatePercent = (duplicateBytes / totalCapacity) * 100;

	// Helper to filter out unknown values
	const filterUnknown = (value: string | null): string | null => {
		if (!value || value.toLowerCase() === 'unknown') return null;
		return value;
	};

	// Convert enum values to strings for safe rendering
	const fileSystem = filterUnknown(
		volume.file_system
			? typeof volume.file_system === 'string'
				? volume.file_system
				: (volume.file_system as any)?.Other ||
					JSON.stringify(volume.file_system)
			: null
	);
	const diskType = filterUnknown(
		volume.disk_type
			? typeof volume.disk_type === 'string'
				? volume.disk_type
				: (volume.disk_type as any)?.Other ||
					JSON.stringify(volume.disk_type)
			: null
	);

	const iconSrc = getVolumeIcon(volume.volume_type, volume.name);
	const volumeTypeStr = filterUnknown(
		typeof volume.volume_type === 'string'
			? volume.volume_type
			: (volume.volume_type as any)?.Other ||
					JSON.stringify(volume.volume_type)
	);

	return (
		<motion.div
			initial={{opacity: 0, y: 10}}
			animate={{opacity: 1, y: 0}}
			transition={{delay: index * 0.05}}
			className="bg-app-box border-app-line/50 overflow-hidden rounded-lg border"
			onContextMenu={isLocal ? contextMenu.show : undefined}
		>
			{/* Top row: Info - fixed height */}
			<div className="flex h-[64px] items-center gap-3 px-3">
				{/* Icon */}
				<img
					src={iconSrc}
					alt={volumeTypeStr ?? undefined}
					className="size-10 flex-shrink-0 opacity-80"
				/>

				{/* Name, actions, and badges */}
				<div className="min-w-0 flex-1">
					<div className="mb-1.5 flex items-center gap-2">
						<span className="text-ink truncate text-sm font-semibold">
							{volume.display_name || volume.name}
						</span>
						{!volume.is_tracked && (
							<EyeSlash
								size={14}
								weight="bold"
								className="text-ink-faint/50"
							/>
						)}
					</div>

					{/* Badges under name - fixed height */}
					<div className="text-ink-dull flex h-[18px] items-center gap-1.5 text-[10px]">
						{fileSystem && (
							<span className="bg-app-box border-app-line rounded border px-1.5 py-0.5">
								{fileSystem}
							</span>
						)}
						{diskType && (
							<span className="bg-app-box border-app-line rounded border px-1.5 py-0.5">
								{getDiskTypeLabel(diskType)}
							</span>
						)}
						{volumeTypeStr && (
							<span className="bg-app-box border-app-line rounded border px-1.5 py-0.5">
								{volumeTypeStr}
							</span>
						)}
						{volume.locked ? (
							<span
								title={translateMessage("The encryption key is not loaded")}
								className="bg-app-box border-app-line text-ink-dull flex items-center gap-1 rounded border px-1.5 py-0.5"
							>
								<Lock size={10} weight="bold" />
								locked
							</span>
						) : (
							!volume.is_mounted && (
								<span className="bg-app-box border-app-line text-ink-faint rounded border px-1.5 py-0.5">
									{translateMessage("unmounted")}</span>
							)
						)}
						{indexingProgress ? (
							<span className="bg-accent/20 border-accent/30 text-accent rounded border px-1.5 py-0.5 font-medium">
								{indexingProgress.filesIndexed.toLocaleString()}{' '}
								files
								{indexingProgress.rate > 0 && (
									<span className="text-accent/70 ml-1">
										({Math.round(indexingProgress.rate)}/s)
									</span>
								)}
							</span>
						) : (
							indexedCount != null && (
								<span className="bg-accent/10 border-accent/20 text-accent rounded border px-1.5 py-0.5">
									{indexedCount.toLocaleString()} files
								</span>
							)
						)}
					</div>
				</div>

				{/* Capacity info - fixed 3-row layout */}
				<div className="flex h-[48px] flex-shrink-0 flex-col justify-between text-right">
					<div className="text-ink text-sm font-medium">
						{formatBytes(totalCapacity)}
					</div>
					<div className="text-ink-dull text-[10px]">
						{formatBytes(availableBytes)} free
					</div>
					<div className="text-ink-faint flex h-3.5 items-center justify-end gap-1.5 text-[10px]">
						{!volume.is_mounted ? (
							<span>
								seen {formatRelativeTime(volume.last_seen_at)}
							</span>
						) : (
							<>
								{volume.read_speed_mbps && (
									<span className="flex items-center gap-0.5">
										<ArrowDown size={10} weight="bold" />
										{volume.read_speed_mbps}MB/s
									</span>
								)}
								{volume.write_speed_mbps && (
									<span className="flex items-center gap-0.5">
										<ArrowUp size={10} weight="bold" />
										{volume.write_speed_mbps}MB/s
									</span>
								)}
							</>
						)}
					</div>
				</div>

				{/* Three dots button - far right */}
				{isLocal && (
					<CircleButton
						icon={DotsThree}
						onClick={(e) => {
							e.stopPropagation();
							contextMenu.show(e);
						}}
						title={translateMessage("Volume actions")}
					/>
				)}
			</div>

			{/* Bottom: Full-width capacity bar with padding */}
			<div className="px-3 pb-3 pt-1">
				<div className="bg-app border-app-line relative h-8 overflow-hidden rounded-md border">
					{/* Base capacity visualization */}
					<div className="flex h-full">
						<motion.div
							initial={{width: 0}}
							animate={{width: `${uniquePercent}%`}}
							transition={{
								duration: 1,
								ease: 'easeOut',
								delay: index * 0.05
							}}
							className="bg-accent border-accent-deep border-r"
							title={`Unique: ${formatBytes(uniqueBytes)} (${uniquePercent.toFixed(1)}%)`}
						/>
						<motion.div
							initial={{width: 0}}
							animate={{width: `${duplicatePercent}%`}}
							transition={{
								duration: 1,
								ease: 'easeOut',
								delay: index * 0.05 + 0.2
							}}
							className="bg-accent/60"
							style={{
								backgroundImage:
									'repeating-linear-gradient(45deg, transparent, transparent 4px, rgba(255,255,255,0.1) 4px, rgba(255,255,255,0.1) 8px)'
							}}
							title={`Duplicate: ${formatBytes(duplicateBytes)} (${duplicatePercent.toFixed(1)}%)`}
						/>
					</div>

					{/* Indexing progress overlay */}
					{indexingProgress && (
						<motion.div
							initial={{width: 0}}
							animate={{
								width: `${(indexingProgress.bytesIndexed / totalCapacity) * 100}%`
							}}
							transition={{duration: 0.3, ease: 'easeOut'}}
							className="bg-accent-deep border-accent-deep absolute inset-y-0 left-0 border-r-2"
							title={`Indexing: ${formatBytes(indexingProgress.bytesIndexed)} / ${formatBytes(totalCapacity)} (${(indexingProgress.percentage * 100).toFixed(1)}%)`}
						>
							{/* Animated shimmer effect */}
							<div
								className="absolute inset-0 opacity-30"
								style={{
									backgroundImage:
										'linear-gradient(90deg, transparent 0%, rgba(255,255,255,0.4) 50%, transparent 100%)',
									backgroundSize: '200% 100%',
									animation: 'shimmer 2s infinite'
								}}
							/>
						</motion.div>
					)}

					{/* Center label showing indexing status */}
					{indexingProgress && (
						<div className="absolute inset-0 flex items-center justify-center">
							<span className="text-ink text-xs font-medium drop-shadow-lg">
								Indexing:{' '}
								{(indexingProgress.percentage * 100).toFixed(1)}
								%
								<span className="text-ink-dull ml-2">
									{formatBytes(indexingProgress.bytesIndexed)}{' '}
									/ {formatBytes(totalCapacity)}
								</span>
							</span>
						</div>
					)}
				</div>
			</div>
		</motion.div>
	);
}
