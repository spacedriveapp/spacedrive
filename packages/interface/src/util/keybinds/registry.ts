import {t as translateMessage} from "../../i18n";
import { defineKeybind } from './types';
import type { KeybindDefinition, KeybindScope } from './types';

// Explorer keybinds
export const explorerKeybinds = {
	// File operations
	openFile: defineKeybind({
		id: 'explorer.openFile',
		get label(){return translateMessage("Open File");},
		combo: { modifiers: ['Cmd'], key: 'o' },
		scope: 'explorer'
	}),

	revealInNativeExplorer: defineKeybind({
		id: 'explorer.revealInNativeExplorer',
		get label(){return translateMessage("Reveal in Native Explorer");},
		combo: { modifiers: ['Cmd', 'Shift'], key: 'r' },
		scope: 'explorer'
	}),

	renameFile: defineKeybind({
		id: 'explorer.renameFile',
		get label(){return translateMessage("Rename");},
		combo: { modifiers: [], key: 'Enter' },
		scope: 'explorer'
	}),

	// Selection
	selectAll: defineKeybind({
		id: 'explorer.selectAll',
		get label(){return translateMessage("Select All");},
		combo: { modifiers: ['Cmd'], key: 'a' },
		scope: 'explorer',
		preventDefault: true
	}),

	// Clipboard
	cut: defineKeybind({
		id: 'explorer.cut',
		get label(){return translateMessage("Cut");},
		combo: { modifiers: ['Cmd'], key: 'x' },
		scope: 'explorer'
	}),

	copy: defineKeybind({
		id: 'explorer.copy',
		get label(){return translateMessage("Copy");},
		combo: { modifiers: ['Cmd'], key: 'c' },
		scope: 'explorer'
	}),

	paste: defineKeybind({
		id: 'explorer.paste',
		get label(){return translateMessage("Paste");},
		combo: { modifiers: ['Cmd'], key: 'v' },
		scope: 'explorer'
	}),

	duplicate: defineKeybind({
		id: 'explorer.duplicate',
		get label(){return translateMessage("Duplicate");},
		combo: { modifiers: ['Cmd'], key: 'd' },
		scope: 'explorer'
	}),

	undo: defineKeybind({
		id: 'explorer.undo',
		get label(){return translateMessage("Undo");},
		combo: { modifiers: ['Cmd'], key: 'z' },
		scope: 'explorer'
	}),

	// Delete
	delete: defineKeybind({
		id: 'explorer.delete',
		get label(){return translateMessage("Delete");},
		combo: {
			macos: { modifiers: ['Cmd'], key: 'Backspace' },
			default: { modifiers: [], key: 'Delete' }
		},
		scope: 'explorer'
	}),

	permanentDelete: defineKeybind({
		id: 'explorer.permanentDelete',
		get label(){return translateMessage("Permanent Delete");},
		combo: {
			macos: { modifiers: ['Cmd', 'Alt'], key: 'Backspace' },
			default: { modifiers: ['Shift'], key: 'Delete' }
		},
		scope: 'explorer'
	}),

	// Navigation
	navigateBack: defineKeybind({
		id: 'explorer.navigateBack',
		get label(){return translateMessage("Navigate Back");},
		combo: { modifiers: ['Cmd'], key: 'ArrowLeft' },
		scope: 'explorer'
	}),

	navigateForward: defineKeybind({
		id: 'explorer.navigateForward',
		get label(){return translateMessage("Navigate Forward");},
		combo: { modifiers: ['Cmd'], key: 'ArrowRight' },
		scope: 'explorer'
	}),

	navigateToParent: defineKeybind({
		id: 'explorer.navigateToParent',
		get label(){return translateMessage("Navigate to Parent");},
		combo: { modifiers: ['Cmd'], key: 'ArrowUp' },
		scope: 'explorer'
	}),

	// View
	toggleMetadata: defineKeybind({
		id: 'explorer.toggleMetadata',
		get label(){return translateMessage("Toggle Metadata");},
		combo: { modifiers: ['Cmd'], key: 'i' },
		scope: 'explorer'
	}),

	toggleQuickPreview: defineKeybind({
		id: 'explorer.toggleQuickPreview',
		get label(){return translateMessage("Quick Preview");},
		combo: { modifiers: [], key: 'Space' },
		scope: 'explorer',
		preventDefault: true
	}),

	// Grid/List navigation (arrow keys)
	moveUp: defineKeybind({
		id: 'explorer.moveUp',
		get label(){return translateMessage("Move Up");},
		combo: { modifiers: [], key: 'ArrowUp' },
		scope: 'explorer'
	}),

	moveDown: defineKeybind({
		id: 'explorer.moveDown',
		get label(){return translateMessage("Move Down");},
		combo: { modifiers: [], key: 'ArrowDown' },
		scope: 'explorer'
	}),

	moveLeft: defineKeybind({
		id: 'explorer.moveLeft',
		get label(){return translateMessage("Move Left");},
		combo: { modifiers: [], key: 'ArrowLeft' },
		scope: 'explorer'
	}),

	moveRight: defineKeybind({
		id: 'explorer.moveRight',
		get label(){return translateMessage("Move Right");},
		combo: { modifiers: [], key: 'ArrowRight' },
		scope: 'explorer'
	}),

	// Multi-select
	extendSelectionUp: defineKeybind({
		id: 'explorer.extendSelectionUp',
		get label(){return translateMessage("Extend Selection Up");},
		combo: { modifiers: ['Shift'], key: 'ArrowUp' },
		scope: 'explorer'
	}),

	extendSelectionDown: defineKeybind({
		id: 'explorer.extendSelectionDown',
		get label(){return translateMessage("Extend Selection Down");},
		combo: { modifiers: ['Shift'], key: 'ArrowDown' },
		scope: 'explorer'
	}),

	extendSelectionLeft: defineKeybind({
		id: 'explorer.extendSelectionLeft',
		get label(){return translateMessage("Extend Selection Left");},
		combo: { modifiers: ['Shift'], key: 'ArrowLeft' },
		scope: 'explorer'
	}),

	extendSelectionRight: defineKeybind({
		id: 'explorer.extendSelectionRight',
		get label(){return translateMessage("Extend Selection Right");},
		combo: { modifiers: ['Shift'], key: 'ArrowRight' },
		scope: 'explorer'
	}),

	// Tag mode
	enterTagMode: defineKeybind({
		id: 'explorer.enterTagMode',
		get label(){return translateMessage("Enter Tag Mode");},
		combo: { modifiers: [], key: 't' },
		scope: 'explorer'
	}),

	exitTagMode: defineKeybind({
		id: 'explorer.exitTagMode',
		get label(){return translateMessage("Exit Tag Mode");},
		combo: { modifiers: [], key: 'Escape' },
		scope: 'explorer'
	}),

	toggleTag1: defineKeybind({
		id: 'explorer.toggleTag1',
		get label(){return translateMessage("Toggle Tag 1");},
		combo: { modifiers: [], key: '1' },
		scope: 'explorer'
	}),

	toggleTag2: defineKeybind({
		id: 'explorer.toggleTag2',
		get label(){return translateMessage("Toggle Tag 2");},
		combo: { modifiers: [], key: '2' },
		scope: 'explorer'
	}),

	toggleTag3: defineKeybind({
		id: 'explorer.toggleTag3',
		get label(){return translateMessage("Toggle Tag 3");},
		combo: { modifiers: [], key: '3' },
		scope: 'explorer'
	}),

	toggleTag4: defineKeybind({
		id: 'explorer.toggleTag4',
		get label(){return translateMessage("Toggle Tag 4");},
		combo: { modifiers: [], key: '4' },
		scope: 'explorer'
	}),

	toggleTag5: defineKeybind({
		id: 'explorer.toggleTag5',
		get label(){return translateMessage("Toggle Tag 5");},
		combo: { modifiers: [], key: '5' },
		scope: 'explorer'
	}),

	toggleTag6: defineKeybind({
		id: 'explorer.toggleTag6',
		get label(){return translateMessage("Toggle Tag 6");},
		combo: { modifiers: [], key: '6' },
		scope: 'explorer'
	}),

	toggleTag7: defineKeybind({
		id: 'explorer.toggleTag7',
		get label(){return translateMessage("Toggle Tag 7");},
		combo: { modifiers: [], key: '7' },
		scope: 'explorer'
	}),

	toggleTag8: defineKeybind({
		id: 'explorer.toggleTag8',
		get label(){return translateMessage("Toggle Tag 8");},
		combo: { modifiers: [], key: '8' },
		scope: 'explorer'
	}),

	toggleTag9: defineKeybind({
		id: 'explorer.toggleTag9',
		get label(){return translateMessage("Toggle Tag 9");},
		combo: { modifiers: [], key: '9' },
		scope: 'explorer'
	}),

	toggleTag10: defineKeybind({
		id: 'explorer.toggleTag10',
		get label(){return translateMessage("Toggle Tag 10");},
		combo: { modifiers: [], key: '0' },
		scope: 'explorer'
	}),

	// Clear selection
	clearSelection: defineKeybind({
		id: 'explorer.clearSelection',
		get label(){return translateMessage("Clear Selection");},
		combo: { modifiers: [], key: 'Escape' },
		scope: 'explorer'
	}),
} as const;

// Global keybinds
export const globalKeybinds = {
	openCommandPalette: defineKeybind({
		id: 'global.openCommandPalette',
		get label(){return translateMessage("Open Command Palette");},
		combo: { modifiers: ['Cmd', 'Shift'], key: 'p' },
		scope: 'global',
		preventDefault: true
	}),

	openSettings: defineKeybind({
		id: 'global.openSettings',
		get label(){return translateMessage("Open Settings");},
		combo: { modifiers: ['Cmd'], key: ',' },
		scope: 'global'
	}),

	newTab: defineKeybind({
		id: 'global.newTab',
		get label(){return translateMessage("New Tab");},
		combo: { modifiers: ['Cmd'], key: 't' },
		scope: 'global',
		preventDefault: true
	}),

	closeTab: defineKeybind({
		id: 'global.closeTab',
		get label(){return translateMessage("Close Tab");},
		combo: { modifiers: ['Cmd'], key: 'w' },
		scope: 'global',
		preventDefault: true
	}),

	nextTab: defineKeybind({
		id: 'global.nextTab',
		get label(){return translateMessage("Next Tab");},
		combo: { modifiers: ['Cmd', 'Shift'], key: ']' },
		scope: 'global'
	}),

	previousTab: defineKeybind({
		id: 'global.previousTab',
		get label(){return translateMessage("Previous Tab");},
		combo: { modifiers: ['Cmd', 'Shift'], key: '[' },
		scope: 'global'
	}),

	selectTab1: defineKeybind({
		id: 'global.selectTab1',
		get label(){return translateMessage("Go to Tab 1");},
		combo: { modifiers: ['Cmd'], key: '1' },
		scope: 'global'
	}),

	selectTab2: defineKeybind({
		id: 'global.selectTab2',
		get label(){return translateMessage("Go to Tab 2");},
		combo: { modifiers: ['Cmd'], key: '2' },
		scope: 'global'
	}),

	selectTab3: defineKeybind({
		id: 'global.selectTab3',
		get label(){return translateMessage("Go to Tab 3");},
		combo: { modifiers: ['Cmd'], key: '3' },
		scope: 'global'
	}),

	selectTab4: defineKeybind({
		id: 'global.selectTab4',
		get label(){return translateMessage("Go to Tab 4");},
		combo: { modifiers: ['Cmd'], key: '4' },
		scope: 'global'
	}),

	selectTab5: defineKeybind({
		id: 'global.selectTab5',
		get label(){return translateMessage("Go to Tab 5");},
		combo: { modifiers: ['Cmd'], key: '5' },
		scope: 'global'
	}),

	selectTab6: defineKeybind({
		id: 'global.selectTab6',
		get label(){return translateMessage("Go to Tab 6");},
		combo: { modifiers: ['Cmd'], key: '6' },
		scope: 'global'
	}),

	selectTab7: defineKeybind({
		id: 'global.selectTab7',
		get label(){return translateMessage("Go to Tab 7");},
		combo: { modifiers: ['Cmd'], key: '7' },
		scope: 'global'
	}),

	selectTab8: defineKeybind({
		id: 'global.selectTab8',
		get label(){return translateMessage("Go to Tab 8");},
		combo: { modifiers: ['Cmd'], key: '8' },
		scope: 'global'
	}),

	selectTab9: defineKeybind({
		id: 'global.selectTab9',
		get label(){return translateMessage("Go to Tab 9");},
		combo: { modifiers: ['Cmd'], key: '9' },
		scope: 'global'
	}),

	focusSearchBar: defineKeybind({
		id: 'global.focusSearchBar',
		get label(){return translateMessage("Focus Search Bar");},
		combo: { modifiers: ['Cmd'], key: 'f' },
		scope: 'global',
		preventDefault: true
	}),
} as const;

// Media viewer keybinds
export const mediaViewerKeybinds = {
	closeViewer: defineKeybind({
		id: 'mediaViewer.close',
		get label(){return translateMessage("Close Viewer");},
		combo: { modifiers: [], key: 'Escape' },
		scope: 'mediaViewer'
	}),

	nextFile: defineKeybind({
		id: 'mediaViewer.nextFile',
		get label(){return translateMessage("Next File");},
		combo: { modifiers: [], key: 'ArrowRight' },
		scope: 'mediaViewer'
	}),

	previousFile: defineKeybind({
		id: 'mediaViewer.previousFile',
		get label(){return translateMessage("Previous File");},
		combo: { modifiers: [], key: 'ArrowLeft' },
		scope: 'mediaViewer'
	}),
} as const;

// Quick preview keybinds
export const quickPreviewKeybinds = {
	close: defineKeybind({
		id: 'quickPreview.close',
		get label(){return translateMessage("Close Preview");},
		combo: { modifiers: [], key: 'Escape' },
		scope: 'quickPreview'
	}),

	closeWithSpace: defineKeybind({
		id: 'quickPreview.closeWithSpace',
		get label(){return translateMessage("Close Preview");},
		combo: { modifiers: [], key: 'Space' },
		scope: 'quickPreview'
	}),
} as const;

// Combined registry
export const KEYBINDS = {
	explorer: explorerKeybinds,
	global: globalKeybinds,
	mediaViewer: mediaViewerKeybinds,
	quickPreview: quickPreviewKeybinds,
} as const;

// Extract all keybind IDs as union type
type KeybindCategory = typeof KEYBINDS;
type ExtractIds<T> = T extends Record<string, KeybindDefinition>
	? T[keyof T]['id']
	: never;

export type KeybindId =
	| ExtractIds<KeybindCategory['explorer']>
	| ExtractIds<KeybindCategory['global']>
	| ExtractIds<KeybindCategory['mediaViewer']>
	| ExtractIds<KeybindCategory['quickPreview']>;

// Helper to get keybind by ID
export function getKeybind(id: KeybindId): KeybindDefinition | undefined {
	for (const category of Object.values(KEYBINDS)) {
		for (const keybind of Object.values(category)) {
			if (keybind.id === id) return keybind;
		}
	}
	return undefined;
}

// Get all keybinds as flat array
export function getAllKeybinds(): KeybindDefinition[] {
	return Object.values(KEYBINDS).flatMap(category => Object.values(category));
}

// Get keybinds by scope
export function getKeybindsByScope(scope: KeybindScope): KeybindDefinition[] {
	return getAllKeybinds().filter(kb => kb.scope === scope);
}
