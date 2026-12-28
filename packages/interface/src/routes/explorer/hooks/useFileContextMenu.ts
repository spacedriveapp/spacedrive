import {t as translateMessage} from "../../../i18n";
import {
	ArrowSquareOut,
	ArrowClockwise,
	Books,
	Browsers,
	Copy,
	Export,
	Eye,
	FilmReel,
	FileArchive,
	FileZip,
	FolderOpen,
	FolderPlus,
	FolderSimple,
	FolderSimplePlus,
	LinkSimple,
	MagnifyingGlass,
	Pencil,
	Planet,
	Robot,
	Scissors,
	ShareNetwork,
	SlidersHorizontal,
	Stack,
	Tag as TagIconComponent,
	Trash,
	TreeStructure
} from '@phosphor-icons/react';
import type {File} from '@sd/ts-client';
import {isVirtualFile} from '@sd/ts-client';
import { toast } from '@spacedrive/primitives';
import {useFileOperationDialog} from '../../../components/modals/FileOperationModal';
import {useMergeFoldersDialog} from '../../../components/modals/MergeFoldersModal';
import {useDeleteDialog} from '../../../components/modals/DeleteModal';
import {useBatchRenameDialog} from '../../../components/modals/RenameModal';
import {useFlattenDialog, useOrganizeDialog} from '../../../components/modals/RearrangeModal';
import {isArchiveName, useArchiveDialog, useExtractDialog} from '../../../components/modals/ArchiveModal';
import {useAttributesDialog} from '../../../components/modals/AttributesModal';
import {useGiveToAgentDialog} from '../../../components/modals/GiveToAgentModal';
import {
	useCreateSpaceDialog,
	useSpaceSettingsDialog
} from '../../../components/Spaces/SpaceDialogs';
import {useSpaces} from '../../../components/Spaces/useSpaces';
import {useAddToLibraryDialog} from '../components/AddToLibraryModal';
import {usePlatform} from '../../../contexts/PlatformContext';
import {useLibraryMutation} from '../../../contexts/SpacedriveContext';
import {useClipboard} from '../../../hooks/useClipboard';
import {useContextMenu} from '../../../hooks/useContextMenu';
import {useOpenWith} from '../../../hooks/useOpenWith';
import {useRefetchTagQueries} from '../../../hooks/useRefetchTagQueries';
import {useTabManager} from '../../../components/TabManager';
import {targetToUrl, useExplorer} from '../context';
import {useSelection} from '../SelectionContext';
import {
	FOOTAGE_JOBS,
	isFootageTarget,
	useFootageActions,
	useFootageCapabilities
} from '../../../components/Footage/useFootage';
import {useDuplicateFiles} from './useDuplicateFiles';
import {useMakeLink} from './useMakeLink';

interface UseFileContextMenuProps {
	file?: File | null;
	selectedFiles: File[];
	selected: boolean;
}

export function useFileContextMenu({
	file,
	selectedFiles,
	selected
}: UseFileContextMenuProps) {
	const {navigateToPath, currentPath, mode} = useExplorer();
	const {createTab} = useTabManager();
	const platform = usePlatform();
	const refetchTagQueries = useRefetchTagQueries();

	const {duplicate} = useDuplicateFiles();
	const {makeLink} = useMakeLink();
	const unapplyTags = useLibraryMutation('tags.unapply', {
		onSuccess: refetchTagQueries
	});
	const createFolder = useLibraryMutation('files.createFolder');
	const openAddToLibrary = useAddToLibraryDialog();
	const generateThumbnails = useLibraryMutation('thumbs.generate');

	const clipboard = useClipboard();
	const openFileOperation = useFileOperationDialog();
	const openMergeFolders = useMergeFoldersDialog();
	const openDelete = useDeleteDialog();
	const openBatchRename = useBatchRenameDialog();
	const openOrganize = useOrganizeDialog();
	const openFlatten = useFlattenDialog();
	const openArchive = useArchiveDialog();
	const openExtract = useExtractDialog();
	const openAttributes = useAttributesDialog();
	const openGiveToAgent = useGiveToAgentDialog();
	const openCreateSpace = useCreateSpaceDialog();
	const openSpaceSettings = useSpaceSettingsDialog();
	const spaces = useSpaces().data?.spaces;
	const filePath =
		file && 'Physical' in file.sd_path ? file.sd_path.Physical.path : undefined;
	const localSpace = filePath
		? spaces?.find((space) => space.path === filePath)
		: undefined;
	const {startRename} = useSelection();
	const footageCapabilities = useFootageCapabilities().data;
	const footage = useFootageActions();

	const openTargets = (selected && selectedFiles.length > 0 ? selectedFiles : [file]).filter(
		(f): f is File => f != null && f.sd_path != null && 'Physical' in f.sd_path
	);

	// Paths on this machine, for the platform calls that take one. Another
	// device's path would name a different file here, or none.
	const localPaths = openTargets.flatMap((f) =>
		f.is_local && 'Physical' in f.sd_path ? [f.sd_path.Physical.path] : []
	);

	// The folder on the clipboard, by name, for the comparison delete's label.
	const clipboardFolderName = (() => {
		const held = clipboard.files[0];
		if (!held || !('Physical' in held)) return '';
		const parts = held.Physical.path.split('/').filter(Boolean);
		return parts[parts.length - 1] ?? held.Physical.path;
	})();
	const {apps, openWithDefault, openWithApp, openMultipleWithApp} =
		useOpenWith(openTargets);

	// Get the files to operate on (multi-select or just this file)
	// Filters out virtual files (they're display-only, not real filesystem entries)
	const getTargetFiles = () => {
		const targets =
			selected && selectedFiles.length > 0 ? selectedFiles : [file];
		// Filter out virtual files - they cannot be copied/moved/deleted
		return targets.filter((f): f is File => f != null && !isVirtualFile(f));
	};

	// Check if any selected files are virtual (to disable certain operations)
	// Footage work reads the bytes here, so every target must be a local
	// video or folder.
	const footageTargets = getTargetFiles();
	const canRunFootage =
		footageTargets.length > 0 && footageTargets.every(isFootageTarget);

	const hasVirtualFiles = selected
		? selectedFiles.some((f) => isVirtualFile(f))
		: file
			? isVirtualFile(file)
			: false;

	return useContextMenu({
		items: [
			{
				icon: ArrowClockwise,
				get label(){return translateMessage("Regenerate Thumbnails");},
				condition: () => getTargetFiles().some((target) => 'Physical' in target.sd_path),
				onClick: async () => {
					try {
						for (const target of getTargetFiles()) {
							if (!('Physical' in target.sd_path)) continue;
							await generateThumbnails.mutateAsync({
								scope: target.sd_path,
								recursive: target.kind === 'Directory',
								mode: 'force'
							});
						}
						toast.success('Thumbnail regeneration started');
					} catch (error) {
						toast.error(`Could not regenerate thumbnails: ${error}`);
					}
				}
			},
			{
				icon: Eye,
				get label(){return translateMessage("Quick Look");},
				onClick: () => {
					if (!file) return;
					console.log('Quick Look:', file.name);
					// TODO: Implement quick look
				},
				keybind: 'Space',
				condition: () => !!file
			},
			{
				icon: FolderOpen,
				get label(){return translateMessage("Open");},
				onClick: async () => {
					if (!file) return;
					if (file.kind === 'Directory') {
						navigateToPath(file.sd_path);
					} else if ('Physical' in file.sd_path) {
						await openWithDefault(file);
					}
				},
				keybind: '⌘O',
				condition: () =>
					!!file &&
					(file.kind === 'Directory' || file.kind === 'File')
			},
			{
				icon: Browsers,
				get label(){return translateMessage("Open in New Tab");},
				onClick: () => {
					if (!file) return;
					createTab(
						file.name,
						targetToUrl({type: 'path', path: file.sd_path})
					);
				},
				condition: () => !!file && file.kind === 'Directory'
			},
			{
				type: 'submenu',
				icon: ArrowSquareOut,
				get label(){return translateMessage("Open With");},
				condition: () =>
					!!file &&
					file.kind === 'File' &&
					'Physical' in file.sd_path &&
					apps.length > 0,
				submenu: apps.map((app) => ({
					label: app.name,
					onClick: async () => {
						if (!file) return;
						if (selected && selectedFiles.length > 1) {
							await openMultipleWithApp(openTargets, app.id);
						} else if ('Physical' in file.sd_path) {
							await openWithApp(file, app.id);
						}
					}
				}))
			},
			{
				icon: MagnifyingGlass,
				get label(){return translateMessage("Show in Finder");},
				onClick: async () => {
					if (!file) return;
					// Extract the physical path from SdPath
					if ('Physical' in file.sd_path) {
						const physicalPath = file.sd_path.Physical.path;
						if (platform.revealFile) {
							try {
								await platform.revealFile(physicalPath);
							} catch (err) {
								console.error('Failed to reveal file:', err);
								toast.error(`Failed to reveal file: ${err}`);
							}
						} else {
							console.log(
								'revealFile not supported on this platform'
							);
						}
					} else {
						console.log('Cannot reveal non-physical file');
					}
				},
				keybind: '⌘⇧R',
				condition: () =>
					!!file &&
					file.is_local &&
					'Physical' in file.sd_path &&
					!!platform.revealFile
			},
			{
				icon: ShareNetwork,
				label:
					selected && selectedFiles.length > 1
						? `Share ${selectedFiles.length} items`
						: 'Share',
				onClick: async () => {
					const paths = localPaths;
					if (paths.length === 0) {
						console.warn('No physical files to share');
						return;
					}
					if (platform.shareFiles) {
						try {
							await platform.shareFiles(paths);
						} catch (err) {
							console.error('Failed to share files:', err);
							toast.error(`Failed to share: ${err}`);
						}
					}
				},
				condition: () =>
					localPaths.length > 0 &&
					localPaths.length === openTargets.length &&
					!!platform.shareFiles
			},
			{
				icon: Robot,
				get label(){return translateMessage("Give to an Agent…");},
				// A grant names a directory on the daemon's own device, so only
				// a local folder can be lent.
				onClick: () => {
					if (!file || !('Physical' in file.sd_path)) return;
					openGiveToAgent({path: file.sd_path.Physical.path, name: file.name});
				},
				condition: () =>
					!!file &&
					file.kind === 'Directory' &&
					file.is_local &&
					'Physical' in file.sd_path &&
					getTargetFiles().length === 1 &&
					!hasVirtualFiles
			},
			{
				icon: Planet,
				label: localSpace ? 'Space Settings…' : 'Make a Space…',
				onClick: () => {
					if (localSpace) return openSpaceSettings(localSpace);
					if (!file || !('Physical' in file.sd_path)) return;
					openCreateSpace({
						kind: 'folder',
						path: file.sd_path.Physical.path,
						name: file.name
					});
				},
				condition: () =>
					!!file &&
					file.kind === 'Directory' &&
					file.is_local &&
					'Physical' in file.sd_path &&
					getTargetFiles().length === 1 &&
					!hasVirtualFiles
			},
			{
				icon: Books,
				get label(){return translateMessage("Add to Library");},
				// Everything on the drive is already searchable. What this adds
				// is what a walk cannot rebuild: tags and notes that stay put,
				// files still listed when the drive is unplugged, and sync to
				// another device.
				onClick: () => {
					if (!file || !('Physical' in file.sd_path)) return;
					openAddToLibrary({
						target: {kind: 'path', path: file.sd_path.Physical.path}
					});
				},
				condition: () =>
					!!file &&
					file.kind === 'Directory' &&
					selectedFiles.length === 1 &&
					'Physical' in file.sd_path &&
					!hasVirtualFiles
			},
			{
				type: 'submenu',
				icon: FilmReel,
				get label(){return translateMessage("Footage");},
				condition: () => canRunFootage,
				submenu: [
					...FOOTAGE_JOBS.map(({job, label, icon}) => ({
						icon,
						label,
						disabled: !footageCapabilities?.[job].available,
						onClick: () => void footage.start(footageTargets, job)
					})),
					{type: 'separator' as const},
					{
						icon: Export,
						get label(){return translateMessage("Export timeline…");},
						disabled: !footageCapabilities?.export.available || !footage.canPickFolder,
						onClick: () => void footage.startExport(footageTargets)
					}
				]
			},
			{type: 'separator'},
			{
				icon: Pencil,
				get label(){return translateMessage("Rename");},
				onClick: () => {
					if (!file) return;
					startRename(file.id);
				},
				keybindId: 'explorer.renameFile',
				condition: () =>
					!!file &&
					selected &&
					selectedFiles.length === 1 &&
					!hasVirtualFiles
			},
			{
				icon: Pencil,
				label: `Rename ${selectedFiles.length} items…`,
				// Rules applied to each name, previewed as they change.
				onClick: () =>
					openBatchRename({
						targets: getTargetFiles()
							.filter((target) => 'Physical' in target.sd_path)
							.map((target) => target.sd_path)
					}),
				keybindId: 'explorer.renameFile',
				condition: () => selected && selectedFiles.length > 1 && !hasVirtualFiles
			},
			{
				icon: FolderPlus,
				get label(){return translateMessage("New Folder");},
				onClick: async () => {
					if (!currentPath) return;
					try {
						const result = await createFolder.mutateAsync({
							parent: currentPath,
							name: 'Untitled Folder',
							items: []
						});
						console.log('Created folder:', result);
					} catch (err) {
						console.error('Failed to create folder:', err);
						toast.error(`Failed to create folder: ${err}`);
					}
				},
				condition: () => !!currentPath
			},
			{
				icon: FolderPlus,
				get label(){return translateMessage("New Folder with Items");},
				onClick: async () => {
					if (!currentPath) return;
					const targets = getTargetFiles();
					if (targets.length === 0) return;

					try {
						const result = await createFolder.mutateAsync({
							parent: currentPath,
							name: 'New Folder',
							items: targets.map((f) => f.sd_path)
						});
						console.log('Created folder with items:', result);
					} catch (err) {
						console.error(
							'Failed to create folder with items:',
							err
						);
						toast.error(`Failed to create folder: ${err}`);
					}
				},
				condition: () =>
					!!currentPath &&
					selectedFiles.length > 0 &&
					!hasVirtualFiles
			},
			{type: 'separator'},
			{
				icon: Copy,
				label:
					selected && selectedFiles.length > 1
						? `Copy ${selectedFiles.length} items`
						: 'Copy',
				onClick: () => {
					const targets = getTargetFiles();
					if (targets.length === 0) {
						console.warn('Cannot copy virtual files');
						return;
					}
					const sdPaths = targets.map((f) => f.sd_path);
					clipboard.copyFiles(
						sdPaths,
						currentPath,
						targets.every((f) => f.kind === 'Directory')
					);
				},
				keybindId: 'explorer.copy',
				condition: () => !hasVirtualFiles
			},
			{
				icon: Scissors,
				label:
					selected && selectedFiles.length > 1
						? `Cut ${selectedFiles.length} items`
						: 'Cut',
				onClick: () => {
					const targets = getTargetFiles();
					if (targets.length === 0) {
						console.warn('Cannot cut virtual files');
						return;
					}
					const sdPaths = targets.map((f) => f.sd_path);
					clipboard.cutFiles(
						sdPaths,
						currentPath,
						targets.every((f) => f.kind === 'Directory')
					);
				},
				keybindId: 'explorer.cut',
				condition: () => !hasVirtualFiles
			},
			{
				icon: Copy,
				get label(){return translateMessage("Paste");},
				onClick: () => {
					if (!clipboard.hasClipboard() || !currentPath) {
						console.log(
							'[Clipboard] Nothing to paste or no destination'
						);
						return;
					}

					const operation =
						clipboard.operation === 'cut' ? 'move' : 'copy';

					console.groupCollapsed(
						`[Clipboard] Pasting ${clipboard.files.length} file${clipboard.files.length === 1 ? '' : 's'} (${operation})`
					);
					console.log('Operation:', operation);
					console.log('Destination:', currentPath);
					console.log('Source files (SdPath objects):');
					clipboard.files.forEach((file, index) => {
						console.log(
							`  [${index}]:`,
							JSON.stringify(file, null, 2)
						);
					});
					console.groupEnd();

					openFileOperation({
						operation,
						sources: clipboard.files,
						destination: currentPath,
						onComplete: () => {
							// Clear clipboard after cut operation completes
							if (clipboard.operation === 'cut') {
								console.log(
									'[Clipboard] Operation completed, clearing clipboard'
								);
								clipboard.clearClipboard();
							} else {
								console.log(
									'[Clipboard] Copy operation completed'
								);
							}
						}
					});
				},
				keybindId: 'explorer.paste',
				condition: () => clipboard.hasClipboard()
			},
			{
				icon: FolderSimplePlus,
				label: `Merge into '${file?.name ?? ''}'`,
				// Paste lands the clipboard in the current directory; this
				// folds the held folders into the folder under the pointer,
				// after showing what that would do. A cut consumes them.
				onClick: () => {
					if (!file || !clipboard.hasClipboard()) return;
					const consume = clipboard.operation === 'cut';
					openMergeFolders({
						sources: clipboard.files,
						destination: file.sd_path,
						consume,
						onComplete: () => {
							if (consume) clipboard.clearClipboard();
						}
					});
				},
				condition: () =>
					clipboard.hasClipboard() &&
					clipboard.foldersOnly &&
					!!file &&
					file.kind === 'Directory' &&
					!hasVirtualFiles
			},
			{
				icon: Copy,
				label:
					selected && selectedFiles.length > 1
						? `Duplicate ${selectedFiles.length} items`
						: 'Duplicate',
				// A numbered copy beside each file, after the copy's validation
				// and with nothing to choose, so no dialog.
				onClick: () => void duplicate(getTargetFiles()),
				keybindId: 'explorer.duplicate',
				condition: () =>
					!hasVirtualFiles &&
					getTargetFiles().some((target) => 'Physical' in target.sd_path)
			},
			{
				icon: TagIconComponent,
				label:
					selected && selectedFiles.length > 1
						? `Remove tag from ${selectedFiles.length} items`
						: 'Remove tag',
				onClick: async () => {
					if (mode.type !== 'tag') return;
					const targets = getTargetFiles();
					if (targets.length === 0) return;
					try {
						await unapplyTags.mutateAsync({
							targets: { type: 'File', ids: targets.map((f) => f.id) },
							tag_ids: [mode.tagId]
						});
					} catch (err) {
						console.error('Failed to remove tag:', err);
						toast.error(`Failed to remove tag: ${err}`);
					}
				},
				condition: () => mode.type === 'tag' && !hasVirtualFiles
			},
			{type: 'separator'},
			{
				icon: Stack,
				get label(){return translateMessage("Remove duplicates inside");},
				// Of each content held more than once under this folder, the
				// first copy in walk order stays; the plan shows both before
				// anything goes.
				onClick: () => {
					if (!file) return;
					openDelete({
						title: `Remove duplicate copies inside '${file.name}'`,
						targets: {
							kind: 'duplicates',
							duplicates: {
								scope: file.sd_path,
								keep: {kind: 'first'},
								min_size: null
							}
						}
					});
				},
				condition: () =>
					!!file &&
					file.kind === 'Directory' &&
					selectedFiles.length <= 1 &&
					'Physical' in file.sd_path &&
					!hasVirtualFiles
			},
			{
				icon: Stack,
				get label(){return translateMessage("Remove other copies");},
				// This file stays; every other copy of its content, anywhere
				// attached, goes.
				onClick: () => {
					if (!file) return;
					openDelete({
						title: `Remove the other copies of '${file.name}'`,
						targets: {
							kind: 'duplicates',
							duplicates: {
								scope: null,
								keep: {kind: 'these', paths: [file.sd_path]},
								min_size: null
							}
						}
					});
				},
				condition: () =>
					!!file &&
					file.kind === 'File' &&
					selectedFiles.length <= 1 &&
					'Physical' in file.sd_path &&
					!hasVirtualFiles
			},
			{
				icon: TreeStructure,
				get label(){return translateMessage("Organize…");},
				// Subfolders by date, kind or extension, previewed as moves.
				onClick: () => {
					if (!file) return;
					openOrganize({scope: file.sd_path});
				},
				condition: () =>
					!!file &&
					file.kind === 'Directory' &&
					selectedFiles.length <= 1 &&
					'Physical' in file.sd_path &&
					!hasVirtualFiles
			},
			{
				icon: FolderSimple,
				get label(){return translateMessage("Flatten…");},
				onClick: () => {
					if (!file) return;
					openFlatten({scope: file.sd_path});
				},
				condition: () =>
					!!file &&
					file.kind === 'Directory' &&
					selectedFiles.length <= 1 &&
					'Physical' in file.sd_path &&
					!hasVirtualFiles
			},
			{
				icon: FileZip,
				label:
					selected && selectedFiles.length > 1
						? `Compress ${selectedFiles.length} items…`
						: 'Compress…',
				onClick: () => {
					if (!currentPath) return;
					const sources = getTargetFiles()
						.filter((target) => 'Physical' in target.sd_path)
						.map((target) => target.sd_path);
					if (sources.length === 0) return;
					openArchive({sources, directory: currentPath});
				},
				condition: () => !!currentPath && !hasVirtualFiles
			},
			{
				icon: FileArchive,
				get label(){return translateMessage("Extract here…");},
				onClick: () => {
					if (!file || !currentPath) return;
					openExtract({archive: file.sd_path, directory: currentPath});
				},
				condition: () =>
					!!file &&
					!!currentPath &&
					file.kind === 'File' &&
					selectedFiles.length <= 1 &&
					'Physical' in file.sd_path &&
					isArchiveName(
						file.extension ? `${file.name}.${file.extension}` : file.name
					) &&
					!hasVirtualFiles
			},
			{
				icon: SlidersHorizontal,
				get label(){return translateMessage("Attributes…");},
				onClick: () => {
					const paths = getTargetFiles()
						.filter((target) => 'Physical' in target.sd_path)
						.map((target) => target.sd_path);
					if (paths.length === 0) return;
					openAttributes({paths});
				},
				condition: () => !hasVirtualFiles
			},
			{
				icon: LinkSimple,
				get label(){return translateMessage("Make link");},
				// A symlink beside the file, named after it, after validation.
				onClick: () => {
					if (!file) return;
					void makeLink(file);
				},
				condition: () =>
					!!file &&
					selectedFiles.length <= 1 &&
					'Physical' in file.sd_path &&
					!hasVirtualFiles
			},
			{
				icon: Trash,
				label: `Delete what '${clipboardFolderName}' already holds`,
				// Removes from this folder the files whose bytes the folder on
				// the clipboard already holds, wherever they sit in it.
				onClick: () => {
					if (!file || clipboard.files.length !== 1) return;
					openDelete({
						title: `Delete from '${file.name}' what '${clipboardFolderName}' already holds`,
						targets: {
							kind: 'comparison',
							comparison: {
								a: file.sd_path,
								b: clipboard.files[0],
								by: 'content',
								show: 'both',
								include_hidden: false
							}
						}
					});
				},
				condition: () =>
					clipboard.hasClipboard() &&
					clipboard.foldersOnly &&
					clipboard.files.length === 1 &&
					!!file &&
					file.kind === 'Directory' &&
					'Physical' in file.sd_path &&
					!hasVirtualFiles &&
					JSON.stringify(clipboard.files[0]) !== JSON.stringify(file.sd_path)
			},
			{
				icon: Trash,
				label:
					selected && selectedFiles.length > 1
						? `Delete ${selectedFiles.length} items`
						: 'Delete',
				// The delete dialog on preflight: the last-copy warning, the
				// rows that go, and the trash or permanent switch.
				onClick: () => {
					const targets = getTargetFiles().filter(
						(target) => 'Physical' in target.sd_path
					);
					if (targets.length === 0) return;
					openDelete({
						title:
							targets.length === 1
								? `Trash '${targets[0].name}'`
								: `Trash ${targets.length} items`,
						targets: {
							kind: 'paths',
							paths: targets.map((target) => target.sd_path)
						}
					});
				},
				keybindId: 'explorer.delete',
				variant: 'danger' as const,
				condition: () => !hasVirtualFiles
			}
		]
	});
}
