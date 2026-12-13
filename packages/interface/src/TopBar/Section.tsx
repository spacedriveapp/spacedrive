import { useRef, useLayoutEffect } from "react";
import { useTopBar, TopBarPosition } from "./Context";
import { OverflowButton } from "./OverflowMenu";

interface TopBarSectionProps {
	position: TopBarPosition;
}

function ItemWrapper({
	id,
	shrinkable,
	children,
}: {
	id: string;
	shrinkable?: boolean;
	children: React.ReactNode;
}) {
	const ref = useRef<HTMLDivElement>(null);
	const { updateItemWidth } = useTopBar();
	const lastWidthRef = useRef<number>(0);

	useLayoutEffect(() => {
		const element = ref.current;
		if (!element) return;

		const updateWidth = () => {
			const width = element.offsetWidth;
			if (width !== lastWidthRef.current) {
				lastWidthRef.current = width;
				updateItemWidth(id, width);
			}
		};

		// Initial measurement
		updateWidth();

		// Observe size changes
		const resizeObserver = new ResizeObserver(() => {
			updateWidth();
		});

		resizeObserver.observe(element);

		return () => {
			resizeObserver.disconnect();
		};
	}, [id, updateItemWidth]);

	return (
		<div
			ref={ref}
			className={
				shrinkable
					? "inline-flex min-w-0 max-w-full shrink overflow-hidden"
					: "inline-flex shrink-0"
			}
		>
			{children}
		</div>
	);
}

export function TopBarSection({ position }: TopBarSectionProps) {
	const containerRef = useRef<HTMLDivElement>(null);
	const { items, visibleItems, overflowItems, setLeftContainerRef, setRightContainerRef } = useTopBar();

	useLayoutEffect(() => {
		if (position === "left") {
			setLeftContainerRef(containerRef);
		} else if (position === "right") {
			setRightContainerRef(containerRef);
		}
	}, [position, setLeftContainerRef, setRightContainerRef]);

	const positionItems = Array.from(items.values()).filter((item) => item.position === position);

	const visible = positionItems.filter((item) => visibleItems.has(item.id));
	const overflow = overflowItems.get(position) || [];

	const containerClass = position === "center"
		? "flex-1 min-w-0 flex items-center justify-center gap-2 overflow-hidden"
		: position === "right"
			? "flex min-w-0 shrink-0 items-center gap-2 overflow-hidden"
			: "flex min-w-0 shrink items-center gap-2 overflow-hidden";

	return (
		<div ref={containerRef} className={containerClass}>
			{visible.map((item) => (
				<ItemWrapper
					key={item.id}
					id={item.id}
					shrinkable={item.id === "path-bar" || item.id === "virtual-path-bar"}
				>
					{item.element}
				</ItemWrapper>
			))}
			{overflow.length > 0 && position !== "center" && (
				<div className="shrink-0">
					<OverflowButton items={overflow} />
				</div>
			)}
		</div>
	);
}