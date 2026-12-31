import {t as translateMessage} from "../../../i18n";
import { useNavigate } from "react-router-dom";
import {
	FolderOpen,
	MagnifyingGlass,
	Trash,
	Database,
} from "@phosphor-icons/react";
import type { LayoutItem as LayoutItemType } from "@sd/ts-client";
import {
	useContextMenu,
	type ContextMenuItem,
	type ContextMenuResult,
} from "../../../hooks/useContextMenu";
import { usePlatform } from "../../../contexts/PlatformContext";
import { useLibraryMutation } from "../../../contexts/SpacedriveContext";
import { isVolumeItem, isPathItem } from "./layoutItemUtils";
import { useExplorer, getLayoutItemKeyFromRoute } from "../../../routes/explorer/context";

interface UseLayoutItemContextMenuOptions {
	item: LayoutItemType;
	path: string | null;
	layoutId?: string;
}

/**
 * Provides context menu functionality for layout items.
 *
 * Menu items include:
 * - Open: Navigate to the item's path
 * - Index Volume: Trigger indexing for volume items
 * - Show in Finder: Reveal file in OS file manager (Path items only)
 * - Remove from Layout: Delete the item from the current layout
 */
export function useLayoutItemContextMenu({
	item,
	path,
	layoutId,
}: UseLayoutItemContextMenuOptions): ContextMenuResult {
	const navigate = useNavigate();
	const platform = usePlatform();
	const { loadPreferencesForLayoutItem } = useExplorer();
	const deleteItem = useLibraryMutation("layouts.delete_item");
	const indexVolume = useLibraryMutation("volumes.index");

	const items: ContextMenuItem[] = [
		{
			icon: FolderOpen,
			get label(){return translateMessage("Open");},
			onClick: () => {
				if (path) {
					// Extract pathname and search from the path
					const [pathname, search] = path.includes("?")
						? [path.split("?")[0], "?" + path.split("?")[1]]
						: [path, ""];
					const layoutItemKey = getLayoutItemKeyFromRoute(pathname, search);
					loadPreferencesForLayoutItem(layoutItemKey);
					navigate(path);
				}
			},
			condition: () => !!path,
		},
		{
			icon: Database,
			get label(){return translateMessage("Index Volume");},
			onClick: async () => {
				if (isVolumeItem(item.item_type)) {
					const fingerprint =
						(item as LayoutItemType & { fingerprint?: string })
							.fingerprint || item.item_type.Volume.volume_id;

					try {
						const result = await indexVolume.mutateAsync({
							fingerprint: fingerprint.toString(),
							scope: "Recursive",
						});
						console.log("Volume indexed:", result.message);
					} catch (err) {
						console.error("Failed to index volume:", err);
					}
				}
			},
			condition: () => isVolumeItem(item.item_type),
		},
		{ type: "separator" },
		{
			icon: MagnifyingGlass,
			get label(){return translateMessage("Show in Finder");},
			onClick: async () => {
				if (isPathItem(item.item_type)) {
					const sdPath = item.item_type.Path.sd_path;
					if (typeof sdPath === "object" && "Physical" in sdPath) {
						const physicalPath = (
							sdPath as { Physical: { path: string } }
						).Physical.path;
						if (platform.revealFile) {
							try {
								await platform.revealFile(physicalPath);
							} catch (err) {
								console.error("Failed to reveal file:", err);
							}
						}
					}
				}
			},
			keybind: "⌘⇧R",
			condition: () => {
				if (!isPathItem(item.item_type)) return false;
				const sdPath = item.item_type.Path.sd_path;
				return (
					typeof sdPath === "object" &&
					"Physical" in sdPath &&
					!!platform.revealFile
				);
			},
		},
		{ type: "separator" },
		{
			icon: Trash,
			get label(){return translateMessage("Remove from Layout");},
			onClick: async () => {
				try {
					await deleteItem.mutateAsync({ item_id: item.id });
				} catch (err) {
					console.error("Failed to remove item:", err);
				}
			},
			variant: "danger" as const,
			condition: () => layoutId != null,
		},
	];

	return useContextMenu({ items });
}