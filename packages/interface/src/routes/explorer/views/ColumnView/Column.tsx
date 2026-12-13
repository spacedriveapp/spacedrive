import { useRef, memo, useCallback } from "react";
import { useVirtualizer, type VirtualItem } from "@tanstack/react-virtual";
import clsx from "clsx";
import type { File, SdPath } from "@sd/ts-client";
import { useNormalizedQuery } from "../../../../contexts/SpacedriveContext";
import { ColumnItem } from "./ColumnItem";
import { useExplorer } from "../../context";
import { usePlanPreviewStore } from "../../hooks/usePlanPreview";
import { useFileContextMenu } from "../../hooks/useFileContextMenu";
import { useOpenWith } from "../../../../hooks/useOpenWith";
import { useSelection } from "../../SelectionContext";

/**
 * Memoized wrapper for ColumnItem to prevent re-renders when selection changes elsewhere.
 * Only re-renders when this specific item's `selected` state changes.
 */
const ColumnItemWrapper = memo(
	function ColumnItemWrapper({
		file,
		files,
		virtualRow,
		selected,
		selectedFiles,
		onSelectFile,
		onNavigate,
	}: {
		file: File;
		files: File[];
		virtualRow: VirtualItem;
		selected: boolean;
		selectedFiles: File[];
		onSelectFile: (
			file: File,
			files: File[],
			multi?: boolean,
			range?: boolean,
		) => void;
		onNavigate: (path: SdPath) => void;
	}) {
		const contextMenu = useFileContextMenu({
			file,
			selectedFiles,
			selected,
		});
		const { openWithDefault } = useOpenWith(file.kind === "File" ? [file] : []);

		const handleClick = useCallback(
			(multi: boolean, range: boolean) => {
				onSelectFile(file, files, multi, range);
			},
			[file, files, onSelectFile],
		);

		const handleDoubleClick = useCallback(async () => {
			if (file.kind === "Directory" && file.sd_path) {
				onNavigate(file.sd_path);
			} else if (file.kind === "File" && file.sd_path && "Physical" in file.sd_path) {
				await openWithDefault(file, onNavigate);
			}
		}, [file, onNavigate, openWithDefault]);

		const handleContextMenu = useCallback(
			async (e: React.MouseEvent) => {
				e.preventDefault();
				e.stopPropagation();
				if (!selected) {
					onSelectFile(file, files, false, false);
				}
				await contextMenu.show(e);
			},
			[file, files, selected, onSelectFile, contextMenu],
		);

		return (
			<div
				style={{
					position: "absolute",
					top: 0,
					left: 0,
					width: "100%",
					height: `${virtualRow.size}px`,
					transform: `translateY(${virtualRow.start}px)`,
				}}
			>
				<ColumnItem
					file={file}
					selected={selected}
					focused={false}
					onClick={handleClick}
					onDoubleClick={handleDoubleClick}
					onContextMenu={handleContextMenu}
				/>
			</div>
		);
	},
	(prev, next) => {
		// Only re-render if selection state or file changed
		if (prev.selected !== next.selected) return false;
		if (prev.file !== next.file) return false;
		if (prev.virtualRow.start !== next.virtualRow.start) return false;
		if (prev.virtualRow.size !== next.virtualRow.size) return false;
		// Ignore: files array, onSelectFile, contextMenu (passed through to handlers)
		return true;
	},
);

interface ColumnProps {
	path: SdPath | null;
	isSelected: (fileId: string) => boolean;
	selectedFileIds: Set<string>;
	onSelectFile: (
		file: File,
		files: File[],
		multi?: boolean,
		range?: boolean,
	) => void;
	onNavigate: (path: SdPath) => void;
	nextColumnPath?: SdPath;
	columnIndex: number;
	isActive: boolean;
	virtualFiles?: File[];
}

export const Column = memo(function Column({
	path,
	isSelected,
	onSelectFile,
	onNavigate,
	nextColumnPath,
	isActive,
	virtualFiles,
}: ColumnProps) {
	const parentRef = useRef<HTMLDivElement>(null);
	const { viewSettings, sortBy } = useExplorer();
	const { selectedFiles } = useSelection();
	const overlay = usePlanPreviewStore((state) => state.preview?.plan.handle ?? null);

	const directoryQuery = useNormalizedQuery({
		query: "files.directory_listing",
		input: {
			path: path!,
			limit: null,
			include_hidden: false,
			sort_by: sortBy as any,
			folders_first: viewSettings.foldersFirst,
			overlay,
		},
		resourceType: "file",
		pathScope: path ?? undefined,
		enabled: !!path && !virtualFiles,
		// includeDescendants defaults to false for exact directory matching
	});

	const files = virtualFiles || (directoryQuery.data as any)?.files || [];

	const rowVirtualizer = useVirtualizer({
		count: files.length,
		getScrollElement: () => parentRef.current,
		estimateSize: () => 32,
		overscan: 10,
	});

	// Only show loading state if we're not using virtual files and the query is actually loading
	if (!virtualFiles && directoryQuery.isLoading) {
		return (
			<div
				className="shrink-0 border-r border-app-line flex items-center justify-center"
				style={{ width: `${viewSettings.columnWidth}px` }}
			>
				<div className="text-sm text-ink-dull">Loading...</div>
			</div>
		);
	}

	return (
		<div
			ref={parentRef}
			className={clsx(
				"shrink-0 border-r border-app-line overflow-auto",
				isActive && "bg-app-box/30",
			)}
			style={{ width: `${viewSettings.columnWidth}px` }}
		>
			<div
				style={{
					height: `${rowVirtualizer.getTotalSize()}px`,
					width: "100%",
					position: "relative",
				}}
			>
				{rowVirtualizer.getVirtualItems().map((virtualRow) => {
					const file = files[virtualRow.index];

					// Check if this file is selected using O(1) lookup
					const fileIsSelected = isSelected(file.id);

					// Check if this file is part of the navigation path
					const isInPath =
						nextColumnPath && file.sd_path
							? JSON.stringify(file.sd_path) ===
								JSON.stringify(nextColumnPath)
							: false;

					return (
						<ColumnItemWrapper
							key={virtualRow.key}
							file={file}
							files={files}
							virtualRow={virtualRow}
							selected={fileIsSelected || isInPath}
							selectedFiles={selectedFiles}
							onSelectFile={onSelectFile}
							onNavigate={onNavigate}
						/>
					);
				})}
			</div>
		</div>
	);
});