import {t as translateMessage} from "../../i18n";
import {
	Camera,
	CircleNotch,
	Clock,
	Eject,
	FilmStrip,
	GearSix,
	HardDrives,
	House,
	Images,
	ListBullets,
	Lock,
	Plugs,
	PuzzlePiece,
	ShieldCheck,
	Trash
} from '@phosphor-icons/react';
import type {Icon} from '@phosphor-icons/react';
import FolderIcon from '@sd/assets/icons/Folder.webp';
import HomeIcon from '@sd/assets/icons/Home.webp';
import type {
	Device,
	SdPath,
	SearchTagsInput,
	SearchTagsOutput,
	SourceInfo,
	LayoutGroup,
	LayoutItem as LayoutItemType
} from '@sd/ts-client';
import {useSidebarStore} from '@sd/ts-client';
import {CircleButton} from '@spacedrive/primitives';
import clsx from 'clsx';
import {useEffect, useMemo, useState} from 'react';
import {useLocation, useNavigate} from 'react-router-dom';
import {usePlatform} from '../../contexts/PlatformContext';
import {SHELL_SIDEBAR_WIDTH} from '../../contexts/ShellGeometryContext';
import {
	useCoreQuery,
	useLibraryMutation,
	useLibraryQuery,
	useNormalizedQuery,
	useSpacedriveClient
} from '../../contexts/SpacedriveContext';
import {useLibraries} from '../../hooks/useLibraries';
import {useIsLightTheme} from '../../hooks/useTheme';
import {
	getLayoutItemKeyFromRoute,
	useExplorer
} from '../../routes/explorer/context';
import {Thumb} from '../../routes/explorer/File/Thumb';
import {useJobCounts} from '../JobManager/hooks/JobsContext';
import {PairingModal} from '../modals/PairingModal';
import {
	availabilityBadge,
	availabilityDescription,
	sourceAvailability,
	type SourceAvailability
} from '../Sources/sourceAvailability';
import {sourceIcon} from '../Sources/sourceIcon';
import {useSyncCount} from '../SyncMonitor/hooks/useSyncCount';
import {TagDot, tagColor} from '../Tags';
import {resolveItemMetadata} from './hooks/layoutItemUtils';
import {useLayoutItemContextMenu} from './hooks/useLayoutItemContextMenu';
import {useSidebarLayout, useLayouts} from './hooks/useLayouts';
import {LibrarySwitcher} from './LibrarySwitcher';
import {SidebarItem} from './SidebarItem';
import {SidebarSection} from './SidebarSection';
import {SpacesSection} from '../Spaces/SpacesSection';

interface SidebarProps {
	isPreviewActive?: boolean;
	presentation?: 'floating' | 'flat';
}

const AVAILABILITY_ICONS: Record<
	Exclude<SourceAvailability, 'available'>,
	Icon
> = {
	offline: Plugs,
	unmounted: Eject,
	locked: Lock
};

function routeForPath(path: SdPath): string {
	return `/explorer?path=${encodeURIComponent(JSON.stringify(path))}`;
}

function sourceRoute(
	source: SourceInfo,
	deviceSlug: string | undefined,
	deviceSlugById?: Record<string, string>
): string {
	// A replica's root lives on its owning device; navigating with that
	// device's slug is what routes the listing to the replicated index.
	const slug = source.device_id
		? deviceSlugById?.[source.device_id]
		: deviceSlug;
	if (source.data_type === 'filesystem' && source.root && slug) {
		return routeForPath({
			Physical: {device_slug: slug, path: source.root}
		});
	}

	return `/sources/${source.id}`;
}

function isSeededDestination(item: LayoutItemType): boolean {
	const type = item.item_type;
	if (typeof type === 'string') {
		return [
			'Overview',
			'Recents',
			'Favorites',
			'FileKinds',
			'Sources',
			'Redundancy',
			'Analyzer'
		].includes(type);
	}

	return 'Collection' in type && type.Collection.slug === 'screenshots';
}

function StoredItem({item, layoutId}: {item: LayoutItemType; layoutId: string}) {
	const {loadPreferencesForLayoutItem} = useExplorer();
	const {icon, label, path} = resolveItemMetadata(item);
	const contextMenu = useLayoutItemContextMenu({item, path, layoutId});
	const iconNode = item.resolved_file ? (
		<Thumb file={item.resolved_file} size={16} className="shrink-0" />
	) : icon.type === 'image' ? (
		<img src={icon.icon} alt="" className="size-4" />
	) : undefined;

	return (
		<SidebarItem
			id={item.id}
			label={label}
			icon={icon.type === 'component' ? icon.icon : undefined}
			iconNode={iconNode}
			href={path ?? undefined}
			disabled={!path}
			onSelect={() => {
				if (!path) return;
				const [pathname, query] = path.split('?');
				loadPreferencesForLayoutItem(
					getLayoutItemKeyFromRoute(
						pathname,
						query === undefined ? '' : `?${query}`
					)
				);
			}}
			onContextMenu={(event) => contextMenu.show(event)}
		/>
	);
}

function StoredGroup({
	group,
	items,
	layoutId
}: {
	group: LayoutGroup;
	items: LayoutItemType[];
	layoutId: string;
}) {
	const [collapsed, setCollapsed] = useState(group.is_collapsed);
	const updateGroup = useLibraryMutation('layouts.update_group');

	useEffect(() => setCollapsed(group.is_collapsed), [group.is_collapsed]);

	const toggle = () => {
		const next = !collapsed;
		setCollapsed(next);
		updateGroup
			.mutateAsync({group_id: group.id, name: null, is_collapsed: next})
			.catch(() => setCollapsed(!next));
	};

	return (
		<SidebarSection
			title={group.name}
			collapsed={collapsed}
			onToggle={toggle}
		>
			{items.map((item) => (
				<StoredItem key={item.id} item={item} layoutId={layoutId} />
			))}
		</SidebarSection>
	);
}

export function Sidebar({
	isPreviewActive = false,
	presentation = 'floating'
}: SidebarProps) {
	const client = useSpacedriveClient();
	const platform = usePlatform();
	const navigate = useNavigate();
	const location = useLocation();
	const {loadPreferencesForLayoutItem} = useExplorer();
	const {data: libraries} = useLibraries();
	const lightTheme = useIsLightTheme();
	const [currentLibraryId, setCurrentLibraryId] = useState<string | null>(
		() => client.getCurrentLibraryId()
	);
	const [isPairingOpen, setIsPairingOpen] = useState(false);
	const {activeJobCount, hasRunningJobs} = useJobCounts();
	const {isSyncing} = useSyncCount();
	const {currentLayoutId, setCurrentLayout} = useSidebarStore();
	const {data: layoutsData} = useLayouts();
	const layouts = layoutsData?.layouts;
	const currentLayout =
		layouts?.find((layout) => layout.id === currentLayoutId) ?? layouts?.[0];
	const {data: layout} = useSidebarLayout(currentLayout?.id ?? null);

	const {data: systemFoldersData} = useLibraryQuery({
		type: 'paths.system_folders',
		input: null
	});
	const systemFolders = systemFoldersData?.folders ?? [];

	const {data: sourcesData} = useLibraryQuery({
		type: 'sources.list',
		input: {data_type: null}
	});
	const sources: SourceInfo[] = sourcesData ? [...sourcesData] : [];

	const {data: devicesData} = useNormalizedQuery<
		{
			include_offline: boolean;
			include_details: boolean;
			show_paired: boolean;
		},
		Device[]
	>({
		query: 'devices.list',
		// Paired devices come from the network registry, and replica source
		// rows need their owning device's slug to route into the explorer.
		input: {
			include_offline: true,
			include_details: false,
			show_paired: true
		},
		resourceType: 'device'
	});
	// Every tag in the library, ordered by path. Tag mode reads the same
	// list, and tag edits refetch it.
	const {data: tagsData} = useNormalizedQuery<
		SearchTagsInput,
		SearchTagsOutput
	>({
		query: 'tags.search',
		input: {query: '', limit: null},
		resourceType: 'tag'
	});
	const tags = tagsData?.tags ?? [];
	// Library pages loaded extensions declare in ui_manifest.json.
	const {data: extensionsData} = useCoreQuery(
		{type: 'extensions.list', input: {}},
		{staleTime: 30_000}
	);
	const extensionViews = (extensionsData?.extensions ?? []).flatMap(
		(extension) =>
			extension.views.map((view) => ({extension, view}))
	);

	const deviceSlug = devicesData?.find((device) => device.is_current)?.slug;
	const deviceSlugById = Object.fromEntries(
		(devicesData ?? []).map((device) => [device.id, device.slug])
	);

	useEffect(() => {
		const handleLibraryChange = (libraryId: string) =>
			setCurrentLibraryId(libraryId);
		client.on('library-changed', handleLibraryChange);
		return () => client.off('library-changed', handleLibraryChange);
	}, [client]);

	useEffect(() => {
		if (libraries && libraries.length > 0 && !currentLibraryId) {
			const libraryId = libraries[0].id;
			if (platform.setCurrentLibraryId) {
				platform
					.setCurrentLibraryId(libraryId)
					.catch((error) =>
						console.error('Failed to select library:', error)
					);
			} else {
				client.setCurrentLibrary(libraryId);
			}
		}
	}, [client, currentLibraryId, libraries, platform]);

	useEffect(() => {
		if (currentLayout && currentLayout.id !== currentLayoutId) {
			setCurrentLayout(currentLayout.id);
		}
	}, [currentLayout, currentLayoutId, setCurrentLayout]);

	const switchLibrary = (libraryId: string) => {
		if (platform.setCurrentLibraryId) {
			platform
				.setCurrentLibraryId(libraryId)
				.catch((error) =>
					console.error('Failed to switch library:', error)
				);
		} else {
			client.setCurrentLibrary(libraryId);
		}
	};

	const openSettings = (page: 'general' | 'library') => {
		platform
			.showWindow?.({type: 'Settings', page})
			.catch((error) => console.error('Failed to open settings:', error));
	};

	const occupiedPlaceRoutes = useMemo(
		() => new Set(systemFolders.map((folder) => routeForPath(folder.sd_path))),
		[systemFolders]
	);
	const visibleSources = sources.filter(
		(source) =>
			!occupiedPlaceRoutes.has(
				sourceRoute(source, deviceSlug, deviceSlugById)
			)
	);
	const photoSource = sources.find((source) => source.data_type === 'photo');
	const otherSources = visibleSources.filter(
		(source) => source.id !== photoSource?.id
	);
	const customRootItems =
		layout?.layout_items.filter((item) => !isSeededDestination(item)) ?? [];
	const customGroups =
		layout?.groups.filter(
			({group, items}) =>
				(group.group_type === 'Custom' ||
					group.group_type === 'QuickAccess') &&
				items.length > 0
		) ?? [];
	const hasPlaces = systemFolders.length > 0 || otherSources.length > 0;
	const activityCount = activeJobCount > 0 ? activeJobCount : undefined;
	const isActivityActive = ['/activity', '/jobs'].includes(location.pathname);
	const activityLabel =
		activityCount === undefined
			? 'Activity'
			: `Activity (${activityCount} active ${activityCount === 1 ? 'job' : 'jobs'})`;

	return (
		<div
			className="flex h-full flex-col p-2"
			style={{width: SHELL_SIDEBAR_WIDTH}}
		>
			<div
				className={clsx(
					'flex h-full flex-col overflow-hidden',
					presentation === 'flat'
						? 'bg-sidebar'
						: [
								'rounded-2xl',
								isPreviewActive
									? 'bg-sidebar/80 backdrop-blur-2xl'
									: 'bg-sidebar/65'
							]
				)}
			>
				<nav
					aria-label={translateMessage("Library")}
					className={clsx(
						'relative z-[51] flex h-full flex-col p-2.5 pb-2',
						platform.platform === 'tauri' && 'pt-[43px]'
					)}
				>
					<LibrarySwitcher
						libraries={libraries}
						currentLibraryId={currentLibraryId}
						layouts={layouts}
						currentLayout={currentLayout}
						onLibrarySwitch={switchLibrary}
						onLayoutSwitch={setCurrentLayout}
						onManageStorage={() => navigate('/sources')}
						onPairDevice={() => setIsPairingOpen(true)}
						onOpenSettings={() => openSettings('library')}
					/>

					<div className="no-scrollbar mask-fade-out mt-4 flex min-h-0 grow flex-col gap-4 overflow-y-auto overflow-x-hidden pb-8">
						<SidebarSection>
							<SidebarItem
								id="home"
								label={translateMessage("Home")}
								icon={House}
								href="/"
							/>
							<SidebarItem
								id="recents"
								label={translateMessage("Recents")}
								icon={Clock}
								href="/recents"
							/>
							{photoSource && (
								<SidebarItem
									id="photos"
									label={translateMessage("Photos")}
									icon={Images}
									href={`/sources/${photoSource.id}`}
								/>
							)}
							<SidebarItem
								id="screenshots"
								label={translateMessage("Screenshots")}
								icon={Camera}
								href="/collection/screenshots"
							/>
							<SidebarItem
								id="videos"
								label={translateMessage("Videos")}
								icon={FilmStrip}
								href="/videos"
							/>
							<SidebarItem
								id="storage"
								label={translateMessage("Storage")}
								icon={HardDrives}
								href="/sources"
								activePathPrefixes={[
									'/sources/adapters',
									'/analyzer'
								]}
							/>
							<SidebarItem
								id="protection"
								label={translateMessage("Protection")}
								icon={ShieldCheck}
								href="/redundancy"
								activePathPrefixes={['/redundancy']}
							/>
							<SidebarItem
								id="trash"
								label={translateMessage("Trash")}
								icon={Trash}
								href="/trash"
								activePathPrefixes={['/trash']}
							/>
						</SidebarSection>

						<SpacesSection deviceSlug={deviceSlug} />

						{hasPlaces && (
							<SidebarSection title={translateMessage("Places")}>
								{systemFolders.map((folder) => {
									const href = routeForPath(folder.sd_path);
									return (
										<SidebarItem
											key={href}
											id={`system-folder-${folder.name.toLowerCase()}`}
											label={translateMessage(folder.name)}
											iconNode={
												<img
													src={
														folder.name === 'Home'
															? HomeIcon
															: FolderIcon
													}
													alt=""
													className="size-[18px] max-w-none"
												/>
											}
											href={href}
											title={folder.path}
											onSelect={() =>
												loadPreferencesForLayoutItem(
													getLayoutItemKeyFromRoute(
														href.split('?')[0],
														`?${href.split('?')[1]}`
													)
												)
											}
										/>
									);
								})}
								{otherSources.map((source) => {
									const href = sourceRoute(
										source,
										deviceSlug,
										deviceSlugById
									);
									const availability =
										sourceAvailability(source);
									const stateLabel =
										availabilityBadge(availability);
									return (
										<SidebarItem
											key={source.id}
											id={`source-${source.id}`}
											label={source.device_label ? source.device_label+' · '+source.name : source.name}
											iconNode={
												<img
													src={sourceIcon(
														source,
														lightTheme,
														devicesData?.find(
															(device) =>
																device.id ===
																source.device_id
														)
													)}
													alt=""
													className="size-[18px] max-w-none"
												/>
											}
											href={href}
											tone={
												availability === 'available'
													? 'default'
													: 'muted'
											}
											status={
												availability === 'available' ||
												!stateLabel
													? undefined
													: {
															icon: AVAILABILITY_ICONS[
																availability
															],
															label: stateLabel
														}
											}
											title={
												availabilityDescription(
													availability,
													undefined
												) ??
												source.root ??
												source.name
											}
											onSelect={() => {
												const [pathname, query] =
													href.split('?');
												loadPreferencesForLayoutItem(
													getLayoutItemKeyFromRoute(
														pathname,
														query === undefined
															? ''
															: `?${query}`
													)
												);
											}}
										/>
									);
								})}
							</SidebarSection>
						)}

						{tags.length > 0 && (
							<SidebarSection title={translateMessage("Tags")}>
								{tags.map((tag) => {
									const href = `/tag/${tag.id}`;
									return (
										<SidebarItem
											key={tag.id}
											id={`tag-${tag.id}`}
											label={tag.name}
											iconNode={
												<TagDot
													color={tagColor(tag)}
													size="md"
												/>
											}
											href={href}
											title={tag.path}
											onSelect={() =>
												loadPreferencesForLayoutItem(
													getLayoutItemKeyFromRoute(
														href,
														''
													)
												)
											}
										/>
									);
								})}
							</SidebarSection>
						)}

						{extensionViews.length > 0 && (
							<SidebarSection title={translateMessage("Extensions")}>
								{extensionViews.map(({extension, view}) => (
									<SidebarItem
										key={`${extension.id}:${view.id}`}
										id={`extension-${extension.id}-${view.id}`}
										label={view.title}
										icon={PuzzlePiece}
										href={`/extensions/${encodeURIComponent(extension.id)}/${encodeURIComponent(view.id)}`}
										title={extension.name}
									/>
								))}
							</SidebarSection>
						)}

						{currentLayout && customRootItems.length > 0 && (
							<SidebarSection title={translateMessage("Pinned")}>
								{customRootItems.map((item) => (
									<StoredItem
										key={item.id}
										item={item}
										layoutId={currentLayout.id}
									/>
								))}
							</SidebarSection>
						)}

						{currentLayout &&
							customGroups.map(({group, items}) => (
								<StoredGroup
									key={group.id}
									group={group}
									items={items}
									layoutId={currentLayout.id}
								/>
							))}
					</div>

					<div className="flex shrink-0 items-center justify-between pt-2">
						<div className="relative">
							<CircleButton
								id="sidebar-item-activity"
								type="button"
								size="lg"
								icon={
									hasRunningJobs || isSyncing
										? CircleNotch
										: ListBullets
								}
								variant={
									isActivityActive ? 'accent' : 'default'
								}
								title={activityLabel}
								aria-label={activityLabel}
								aria-current={
									isActivityActive ? 'page' : undefined
								}
								onClick={() => navigate('/activity')}
								className={clsx(
									'focus-visible:ring-accent/70 outline-none focus-visible:ring-2',
									(hasRunningJobs || isSyncing) &&
										'[&>svg]:animate-spin'
								)}
							/>
							{activityCount !== undefined && (
								<span
									aria-hidden="true"
									className="bg-accent pointer-events-none absolute -right-1 -top-1 flex h-4 min-w-4 items-center justify-center rounded-full px-1 text-[10px] font-semibold text-white"
								>
									{activityCount}
								</span>
							)}
						</div>
						<CircleButton
							id="sidebar-item-settings"
							type="button"
							size="lg"
							icon={GearSix}
							title={translateMessage("Settings")}
							aria-label={translateMessage("Settings")}
							onClick={() => openSettings('general')}
							className="focus-visible:ring-accent/70 outline-none focus-visible:ring-2"
						/>
					</div>
				</nav>
			</div>

			<PairingModal
				isOpen={isPairingOpen}
				onClose={() => setIsPairingOpen(false)}
			/>
		</div>
	);
}
