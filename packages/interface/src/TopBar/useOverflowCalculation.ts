import { useCallback, useLayoutEffect, useRef } from "react";
import { useTopBar, useTopBarInternal, TopBarItem, TopBarPosition } from "./Context";

const GAP = 8;
const OVERFLOW_BUTTON_WIDTH = 44;

function sortByPriority(a: TopBarItem, b: TopBarItem): number {
	const priorityOrder = { high: 0, normal: 1, low: 2 };
	return priorityOrder[a.priority] - priorityOrder[b.priority];
}

function calculateFitting(
	items: TopBarItem[],
	containerWidth: number
): { visible: TopBarItem[]; overflow: TopBarItem[]; usedWidth: number } {
	const visible: TopBarItem[] = [];
	const overflow: TopBarItem[] = [];

	let usedWidth = 0;
	let willHaveOverflow = false;
	const SAFETY_MARGIN = 16; // Small buffer so adjacent sections never crowd overflow buttons

	// First pass: add all high-priority items
	for (const item of items) {
		if (item.priority === "high") {
			visible.push(item);
			usedWidth += item.width + GAP;
		}
	}

	const nonHighCount = items.filter((item) => item.priority !== "high").length;

	// Second pass: add normal/low priority items until we run out of space
	let seenNonHigh = 0;
	for (const item of items) {
		if (item.priority === "high") continue;
		seenNonHigh += 1;

		const itemWidth = item.width + GAP;
		const hasMoreAfter = seenNonHigh < nonHighCount;
		const reservedSpace =
			willHaveOverflow || hasMoreAfter ? OVERFLOW_BUTTON_WIDTH : 0;

		if (usedWidth + itemWidth + reservedSpace + SAFETY_MARGIN <= containerWidth) {
			visible.push(item);
			usedWidth += itemWidth;
		} else {
			overflow.push(item);
			willHaveOverflow = true;
		}
	}

	const totalWidth =
		usedWidth + (overflow.length > 0 ? OVERFLOW_BUTTON_WIDTH : 0);
	return { visible, overflow, usedWidth: totalWidth };
}

export function useOverflowCalculation(layoutKey?: number) {
	const { items, leftContainerRef, rightContainerRef } = useTopBar();
	const { setVisibleItems, setOverflowItems, recalculationTrigger } = useTopBarInternal();
	const parentContainerRef = useRef<HTMLDivElement>(null);

	const lastVisibleRef = useRef<Set<string>>(new Set());
	const lastOverflowRef = useRef<Map<TopBarPosition, TopBarItem[]>>(new Map());

	const calculateOverflow = useCallback(() => {
		if (!leftContainerRef?.current || !rightContainerRef?.current || !parentContainerRef.current) return;

		const parentEl = parentContainerRef.current;
		const parentWidth = parentEl.offsetWidth;
		const computedStyle = window.getComputedStyle(parentEl);
		const horizontalPadding =
			(parseFloat(computedStyle.paddingLeft) || 0) +
			(parseFloat(computedStyle.paddingRight) || 0);
		const SECTION_GAPS = 24; // gap-3 between 3 sections = 12px * 2

		// Account for dynamic left padding (e.g. macOS traffic lights when sidebar collapses).
		const totalAvailable = Math.max(0, parentWidth - horizontalPadding - SECTION_GAPS);

		const leftItems = Array.from(items.values())
			.filter(item => item.position === "left")
			.sort(sortByPriority);

		const rightItems = Array.from(items.values())
			.filter(item => item.position === "right")
			.sort(sortByPriority);

		const centerItems = Array.from(items.values())
			.filter(item => item.position === "center");

		// Reserve space for high-priority items on the right before sizing the left side,
		// so wide paths on the left never squeeze or collide with right-side controls.
		const rightMinWidth = rightItems
			.filter((item) => item.priority === "high")
			.reduce((sum, item) => sum + item.width + GAP, 0);
		const maxSideWidth = totalAvailable * 0.45;
		const leftBudget =
			centerItems.length === 0
				? Math.max(0, Math.min(totalAvailable * 0.65, totalAvailable - rightMinWidth))
				: maxSideWidth;

		const leftResult = calculateFitting(leftItems, leftBudget);
		const effectiveLeftWidth = Math.min(leftResult.usedWidth, leftBudget);
		const rightBudget =
			centerItems.length === 0
				? Math.max(0, totalAvailable - effectiveLeftWidth)
				: Math.min(maxSideWidth, Math.max(0, totalAvailable - effectiveLeftWidth));
		const rightResult = calculateFitting(rightItems, rightBudget);

		const newVisibleItems = new Set([
			...leftResult.visible.map(item => item.id),
			...rightResult.visible.map(item => item.id),
			...centerItems.map(item => item.id),
		]);

		const newOverflowItems = new Map<TopBarPosition, TopBarItem[]>([
			["left", leftResult.overflow],
			["right", rightResult.overflow],
			["center", []],
		]);

		// Only update if visible items actually changed
		const visibleChanged =
			newVisibleItems.size !== lastVisibleRef.current.size ||
			!Array.from(newVisibleItems).every(id => lastVisibleRef.current.has(id));

		// Only update if overflow items actually changed
		const overflowChanged =
			leftResult.overflow.length !== (lastOverflowRef.current.get("left")?.length ?? 0) ||
			rightResult.overflow.length !== (lastOverflowRef.current.get("right")?.length ?? 0);

		if (visibleChanged) {
			lastVisibleRef.current = newVisibleItems;
			setVisibleItems(newVisibleItems);
		}

		if (overflowChanged) {
			lastOverflowRef.current = newOverflowItems;
			setOverflowItems(newOverflowItems);
		}
	}, [items, leftContainerRef, rightContainerRef, setVisibleItems, setOverflowItems]);

	useLayoutEffect(() => {
		calculateOverflow();
	}, [calculateOverflow, recalculationTrigger, layoutKey]);

	// Watch parent container size changes with ResizeObserver
	useLayoutEffect(() => {
		const parentEl = parentContainerRef.current;
		if (!parentEl) return;

		const resizeObserver = new ResizeObserver(() => {
			calculateOverflow();
		});

		resizeObserver.observe(parentEl);

		return () => {
			resizeObserver.disconnect();
		};
	}, [calculateOverflow]);

	return parentContainerRef;
}