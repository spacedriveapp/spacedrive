import {t as translateMessage} from "../../i18n";
import {ArrowSquareOut} from '@phosphor-icons/react';
import type {File} from '@sd/ts-client';
import clsx from 'clsx';
import {useEffect, useMemo, useState} from 'react';
import {usePlatform} from '../../contexts/PlatformContext';
import {useLibraryQuery} from '../../contexts/SpacedriveContext';
import {useSelection} from '../../routes/explorer/SelectionContext';
import {FileInspector} from './variants/FileInspector';
import {MultiFileInspector} from './variants/MultiFileInspector';

// Re-export primitives for convenience
export {InfoRow, Tag, Section, Divider, Tabs, TabContent} from './primitives';

export type InspectorVariant =
	| {type: 'file'; file: File}
	| {type: 'multi-file'; files: File[]}
	| {type: 'empty'}
	| null;

interface InspectorProps {
	onPopOut?: () => void;
	showPopOutButton?: boolean;
	isPreviewActive?: boolean;
	presentation?: 'floating' | 'inset';
}

export function Inspector({
	onPopOut,
	showPopOutButton = true,
	isPreviewActive = false,
	presentation = 'floating'
}: InspectorProps) {
	const {selectedFiles} = useSelection();

	// Compute inspector variant based on selection
	const variant: InspectorVariant = useMemo(() => {
		if (selectedFiles.length > 1) {
			// Multiple files selected
			return {type: 'multi-file', files: selectedFiles};
		}
		if (selectedFiles.length > 0 && selectedFiles[0]) {
			return {type: 'file', file: selectedFiles[0]};
		}
		return {type: 'empty'};
	}, [selectedFiles]);

	return (
		<InspectorView
			variant={variant}
			onPopOut={onPopOut}
			showPopOutButton={showPopOutButton}
			isPreviewActive={isPreviewActive}
			presentation={presentation}
		/>
	);
}

interface InspectorViewProps {
	variant: InspectorVariant;
	onPopOut?: () => void;
	showPopOutButton?: boolean;
	isPreviewActive?: boolean;
	hideDragRegion?: boolean;
	presentation?: 'floating' | 'inset';
}

function InspectorView({
	variant,
	onPopOut,
	showPopOutButton = true,
	isPreviewActive = false,
	hideDragRegion = false,
	presentation = 'floating'
}: InspectorViewProps) {
	return (
		<div
			className={clsx(
				'relative flex h-full flex-col overflow-hidden',
				presentation === 'inset'
					? 'inspector-content-plane border-app-line bg-app border-l'
					: [
							'rounded-2xl',
							isPreviewActive
								? 'bg-sidebar/80 backdrop-blur-2xl'
								: 'bg-sidebar/65'
						]
			)}
		>
			{/* Drag region for macOS traffic lights area */}
			{!hideDragRegion && (
				<div
					data-tauri-drag-region
					className="pointer-events-none absolute inset-x-0 top-0 z-[60] h-[52px]"
				/>
			)}

			<div className="relative z-[51] flex h-full flex-col p-2.5 pb-2">
				{/* Variant-specific content */}
				{!variant || variant.type === 'empty' ? (
					<EmptyState />
				) : variant.type === 'file' ? (
					<FileInspector file={variant.file} />
				) : variant.type === 'multi-file' ? (
					<MultiFileInspector files={variant.files} />
				) : null}

				{/* Footer with pop-out button */}
				{showPopOutButton && onPopOut && (
					<div className="border-sidebar-line mt-2.5 flex justify-center border-t pt-2">
						<button
							onClick={onPopOut}
							className="hover:bg-sidebar-selected rounded-lg p-1.5 transition-colors"
							title={translateMessage("Pop out Inspector")}
						>
							<ArrowSquareOut
								className="text-sidebar-inkDull hover:text-sidebar-ink size-4 transition-colors"
								weight="bold"
							/>
						</button>
					</div>
				)}
			</div>
		</div>
	);
}

function EmptyState() {
	return (
		<div className="flex flex-1 items-center justify-center px-4 text-center">
			<p className="text-sidebar-inkDull text-xs">
				{translateMessage("Select an item to view details")}</p>
		</div>
	);
}

/**
 * Popout Inspector - Queries selected files from platform state
 * This is used when the inspector is opened in a separate window
 */
export function PopoutInspector() {
	const platform = usePlatform();
	const [selectedFileIds, setSelectedFileIds] = useState<string[]>([]);

	// Apply macOS titlebar styling after window is ready
	useEffect(() => {
		if (platform.applyMacOSStyling) {
			platform.applyMacOSStyling().catch((err) => {
				console.warn('Failed to apply macOS styling:', err);
			});
		}
	}, [platform]);

	// Query selected file IDs from platform on mount
	useEffect(() => {
		if (platform.getSelectedFileIds) {
			platform
				.getSelectedFileIds()
				.then((fileIds) => {
					setSelectedFileIds(fileIds);
				})
				.catch((err) => {
					console.error('Failed to get selected file IDs:', err);
				});
		}
	}, [platform]);

	// Listen for selection changes from main window
	useEffect(() => {
		if (!platform.onSelectedFilesChanged) return;

		let unlisten: (() => void) | undefined;
		let mounted = true;

		platform
			.onSelectedFilesChanged((fileIds) => {
				if (mounted) {
					setSelectedFileIds(fileIds);
				}
			})
			.then((unlistenFn) => {
				if (mounted) {
					unlisten = unlistenFn;
				} else {
					unlistenFn();
				}
			})
			.catch((err) => {
				console.error(
					'Failed to listen for selected files changes:',
					err
				);
			});

		return () => {
			mounted = false;
			unlisten?.();
		};
	}, [platform]);

	// Fetch the first selected file
	const firstFileId = selectedFileIds[0] || null;

	const {data: file, isLoading} = useLibraryQuery(
		{
			type: 'files.by_id',
			input: {file_id: firstFileId!}
		},
		{
			enabled: !!firstFileId
		}
	);

	// Compute inspector variant
	const variant: InspectorVariant = file
		? {type: 'file', file}
		: selectedFileIds.length > 0
			? {type: 'empty'} // Loading state
			: {type: 'empty'}; // No selection

	if (isLoading) {
		return (
			<div className="bg-sidebar/65 flex h-full flex-col overflow-hidden rounded-2xl">
				<div className="flex flex-1 items-center justify-center">
					<p className="text-sidebar-inkDull text-xs">{translateMessage("Loading...")}</p>
				</div>
			</div>
		);
	}

	return (
		<InspectorView
			variant={variant}
			showPopOutButton={false}
			hideDragRegion={true}
		/>
	);
}
