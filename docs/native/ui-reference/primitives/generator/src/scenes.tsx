// Scene registry for HRN-1. One scene = one rendered React state of a SpaceUI primitive.
// Scene ids are the names the native preview gallery will use. Order matters: the 32
// exports Spacedrive actually imports (group "used") come first, then the rest.
import React, { useEffect } from "react";
import * as P from "@spacedrive/primitives";
import {
  Plus, Gear, MagnifyingGlass, Trash, Copy, Folder, Star, House, Tag, Info,
} from "@phosphor-icons/react";
import { useForm } from "react-hook-form";

export type State = "default" | "hover" | "focus" | "active";
export interface Action { type: "click" | "hover" | "contextmenu"; selector: string }
export interface Scene {
  id: string;
  group: "used" | "rest";
  exports: string[];
  kind?: "element" | "overlay";
  states?: State[];
  width?: number;
  pad?: string;
  viewport?: { w: number; h: number };
  target?: string;
  actions?: Action[];
  wait?: number;
  props?: Record<string, string | number | boolean>;
  note?: string;
  node: () => React.ReactNode;
}

const noop = () => {};
const INTERACTIVE: State[] = ["default", "hover", "focus", "active"];
const scenes: Scene[] = [];
const add = (s: Scene) => { scenes.push(s); };
let G: "used" | "rest" = "used";

// ───────────────────────── USED (32 exports) ─────────────────────────
const BV = ["default", "subtle", "outline", "dotted", "gray", "accent", "colored", "bare"] as const;
const BS = ["icon", "lg", "md", "sm", "xs"] as const;
const BR = ["none", "left", "right", "both", "full"] as const;
const btn = (v: any, s: any, r: any, extra: any = {}) => (
  <P.Button
    variant={v} size={s} rounding={r}
    className={v === "colored" ? "border-status-error bg-status-error" : undefined}
    {...extra}
  >
    {s === "icon" ? <Plus weight="bold" className="size-4" /> : "Button"}
  </P.Button>
);
const COLORED_NOTE = "variant=colored supplies its bg from the caller, as the interface does (className=\"border-status-error bg-status-error\").";
for (const v of BV) for (const s of BS) add({
  id: `button/variant-${v}/size-${s}`, group: G, exports: ["Button", "buttonStyles", "buttonVariants"],
  states: INTERACTIVE, props: { variant: v, size: s, rounding: "both" },
  note: v === "colored" ? COLORED_NOTE : undefined, node: () => btn(v, s, "both"),
});
for (const v of BV) for (const s of BS) add({
  id: `button/variant-${v}/size-${s}/disabled`, group: G, exports: ["Button"],
  props: { variant: v, size: s, disabled: true }, node: () => btn(v, s, "both", { disabled: true }),
});
for (const v of BV) for (const r of BR) add({
  id: `button/variant-${v}/rounding-${r}`, group: G, exports: ["Button"],
  props: { variant: v, size: "sm", rounding: r }, node: () => btn(v, "sm", r),
});
for (const v of ["default", "accent", "gray"] as const) {
  add({ id: `button/variant-${v}/loading`, group: G, exports: ["Button"], props: { variant: v, loading: true }, node: () => btn(v, "sm", "both", { loading: true }) });
  add({ id: `button/variant-${v}/link`, group: G, exports: ["Button"], states: ["default", "hover"], props: { variant: v, href: "#" }, node: () => btn(v, "sm", "both", { href: "#" }) });
  add({ id: `button/variant-${v}/with-icon`, group: G, exports: ["Button"], states: INTERACTIVE, props: { variant: v, icon: true },
    node: () => <P.Button variant={v}><Gear weight="bold" className="size-4" />Settings</P.Button> });
}

const CV = ["default", "active", "accent", "solid"] as const;
const CS = ["sm", "md", "lg"] as const;
for (const v of CV) for (const s of CS) add({
  id: `circle-button/variant-${v}/size-${s}`, group: G, exports: ["CircleButton"], states: INTERACTIVE, props: { variant: v, size: s },
  node: () => <P.CircleButton variant={v} size={s} icon={Plus} />,
});
for (const v of ["default", "accent"] as const) add({
  id: `circle-button/variant-${v}/with-label`, group: G, exports: ["CircleButton"], states: INTERACTIVE, props: { variant: v, label: true },
  node: () => <P.CircleButton variant={v} icon={Plus}>New tab</P.CircleButton>,
});
add({ id: "circle-button/disabled", group: G, exports: ["CircleButton"], props: { disabled: true }, node: () => <P.CircleButton icon={Plus} disabled /> });
add({ id: "circle-button-group/three", group: G, exports: ["CircleButtonGroup"], states: ["default", "hover"], target: "#stage button",
  node: () => <P.CircleButtonGroup><P.CircleButton icon={Plus} /><P.CircleButton icon={Gear} /><P.CircleButton icon={Trash} /></P.CircleButtonGroup> });

add({ id: "popover/open", group: G, exports: ["Popover", "usePopover"], kind: "overlay", viewport: { w: 420, h: 220 }, pad: "24px", wait: 400,
  node: () => <PopoverScene /> });
function PopoverScene() {
  const p = P.usePopover();
  useEffect(() => { p.setOpen(true); }, []);
  return (
    <P.Popover.Root open={p.open} onOpenChange={p.setOpen}>
      <P.Popover.Trigger asChild><P.Button variant="gray">Open popover</P.Button></P.Popover.Trigger>
      <P.Popover.Content className="w-60 p-3">
        <div className="text-sm font-medium">Popover title</div>
        <div className="mt-1 text-xs text-ink-dull">Panel content rendered by Popover.Content.</div>
      </P.Popover.Content>
    </P.Popover.Root>
  );
}

const IV = ["default", "transparent"] as const;
const IS = ["xs", "sm", "md", "lg", "xl"] as const;
for (const v of IV) for (const s of IS) for (const filled of [false, true]) add({
  id: `input/variant-${v}/size-${s}/${filled ? "filled" : "empty"}`, group: G, exports: ["Input", "inputStyles", "inputSizes"], width: 240, states: ["default", "focus"], target: "input",
  props: { variant: v, size: s, filled },
  node: () => <P.Input variant={v} size={s} placeholder="Placeholder" defaultValue={filled ? "Value text" : undefined} />,
});
add({ id: "input/error", group: G, exports: ["Input"], width: 240, states: ["default", "focus"], target: "input", props: { error: true },
  node: () => <P.Input error defaultValue="Bad value" /> });
add({ id: "input/disabled", group: G, exports: ["Input"], width: 240, props: { disabled: true }, node: () => <P.Input disabled defaultValue="Disabled" /> });
add({ id: "input/icon-left", group: G, exports: ["Input"], width: 240, states: ["default", "focus"], target: "input", props: { icon: "left" }, node: () => <P.Input icon={MagnifyingGlass} placeholder="Search" /> });
add({ id: "input/icon-right", group: G, exports: ["Input"], width: 240, states: ["default", "focus"], target: "input", props: { icon: "right" }, node: () => <P.Input icon={MagnifyingGlass} iconPosition="right" placeholder="Search" /> });
add({ id: "input/right-slot", group: G, exports: ["Input"], width: 240, props: { right: true }, node: () => <P.Input placeholder="Name" right={<span className="text-xs text-ink-faint">.txt</span>} /> });
add({ id: "password-input/hidden", group: G, exports: ["PasswordInput"], width: 240, states: ["default", "focus"], target: "input", node: () => <P.PasswordInput defaultValue="hunter2secret" /> });
add({ id: "password-input/revealed", group: G, exports: ["PasswordInput"], width: 240, actions: [{ type: "click", selector: "button[aria-label='Show Password']" }], node: () => <P.PasswordInput defaultValue="hunter2secret" /> });
add({ id: "label/default", group: G, exports: ["Label"], node: () => <P.Label>Library name</P.Label> });
add({ id: "label/with-input", group: G, exports: ["Label", "Input"], width: 240, node: () => <div className="space-y-1.5"><P.Label slug="n">Library name</P.Label><P.Input id="n" defaultValue="Photos" /></div> });
add({ id: "search-bar/empty", group: G, exports: ["SearchBar"], width: 240, states: ["default", "hover", "focus"], target: "input", node: () => <P.SearchBar /> });
add({ id: "search-bar/filled", group: G, exports: ["SearchBar"], width: 240, states: ["default", "hover"], target: "input", node: () => <P.SearchBar value="release notes" onChange={noop} /> });

for (const s of CS.length ? (["sm", "md", "lg"] as const) : []) for (const on of [false, true]) add({
  id: `switch/size-${s}/${on ? "on" : "off"}`, group: G, exports: ["Switch"], states: ["default", "hover", "focus"], props: { size: s, checked: on },
  node: () => <P.Switch size={s} checked={on} onCheckedChange={noop} />,
});
for (const on of [false, true]) add({ id: `switch/disabled/${on ? "on" : "off"}`, group: G, exports: ["Switch"], props: { disabled: true, checked: on }, node: () => <P.Switch disabled checked={on} onCheckedChange={noop} /> });

for (const c of [false, true, "indeterminate"] as const) add({
  id: `radix-checkbox/${c === true ? "checked" : c === false ? "unchecked" : "indeterminate"}`, group: G, exports: ["RadixCheckbox"], states: ["default", "hover", "focus"], props: { checked: String(c) },
  node: () => <P.RadixCheckbox name={`c-${c}`} label="Checkbox label" checked={c} onCheckedChange={noop} />,
});
add({ id: "radix-checkbox/disabled", group: G, exports: ["RadixCheckbox"], props: { disabled: true }, node: () => <P.RadixCheckbox name="cd" label="Disabled" disabled /> });

for (const v of [0, 50, 100]) add({ id: `slider/value-${v}`, group: G, exports: ["Slider"], width: 240, states: ["default", "focus"], props: { value: v },
  node: () => <P.Slider value={[v]} min={0} max={100} onValueChange={noop} /> });
add({ id: "slider/disabled", group: G, exports: ["Slider"], width: 240, props: { disabled: true }, node: () => <P.Slider value={[50]} disabled onValueChange={noop} /> });

for (const s of ["sm", "md", "lg"] as const) for (const kind of ["value", "placeholder"] as const) add({
  id: `select/size-${s}/${kind}`, group: G, exports: ["Select"], width: 200, states: ["default", "hover", "focus"], target: "[role=combobox]", props: { size: s },
  node: () => <P.Select size={s} value={kind === "value" ? "alpha" : ""} placeholder="Choose…" onChange={noop}><P.SelectOption value="alpha">Alpha</P.SelectOption></P.Select>,
});
add({ id: "select/disabled", group: G, exports: ["Select"], width: 200, props: { disabled: true }, node: () => <P.Select disabled value="alpha" onChange={noop}><P.SelectOption value="alpha">Alpha</P.SelectOption></P.Select> });
for (const s of ["sm", "md"] as const) add({
  id: `select/size-${s}/open`, group: G, exports: ["Select", "SelectOption"], kind: "overlay", viewport: { w: 320, h: 240 }, pad: "24px", width: 200, wait: 400, props: { size: s },
  actions: [{ type: "click", selector: "[role=combobox]" }],
  node: () => <P.Select size={s} value="beta" onChange={noop}>{["Alpha", "Beta", "Gamma", "Delta"].map((n) => <P.SelectOption key={n} value={n.toLowerCase()}>{n}</P.SelectOption>)}</P.Select>,
});
add({ id: "select/open-hover-option", group: G, exports: ["Select", "SelectOption"], kind: "overlay", viewport: { w: 320, h: 240 }, pad: "24px", width: 200, wait: 400,
  actions: [{ type: "click", selector: "[role=combobox]" }, { type: "hover", selector: "[role=option]:nth-of-type(3)" }],
  node: () => <P.Select value="beta" onChange={noop}>{["Alpha", "Beta", "Gamma", "Delta"].map((n) => <P.SelectOption key={n} value={n.toLowerCase()}>{n}</P.SelectOption>)}</P.Select> });

for (const v of ["default", "sidebar", "ghost"] as const) for (const s of CS) add({
  id: `select-pill/variant-${v}/size-${s}`, group: G, exports: ["SelectPill"], states: ["default", "hover", "focus"], props: { variant: v, size: s },
  node: () => <P.SelectPill variant={v} size={s}>Pill label</P.SelectPill>,
});
add({ id: "select-pill/hide-caret", group: G, exports: ["SelectPill"], props: { hideCaret: true }, node: () => <P.SelectPill hideCaret>No caret</P.SelectPill> });

for (const s of CS) for (const sel of [false, true]) add({
  id: `option-list-item/size-${s}/${sel ? "selected" : "unselected"}`, group: G, exports: ["OptionListItem"], width: 180, states: ["default", "hover"], props: { size: s, selected: sel },
  node: () => <P.OptionListItem size={s} selected={sel}>Option</P.OptionListItem>,
});
add({ id: "option-list/three", group: G, exports: ["OptionList", "OptionListItem"], width: 180,
  node: () => <P.OptionList><P.OptionListItem>First</P.OptionListItem><P.OptionListItem selected>Second</P.OptionListItem><P.OptionListItem>Third</P.OptionListItem></P.OptionList> });

for (const pos of ["top", "right", "bottom", "left"] as const) add({
  id: `tooltip/position-${pos}`, group: G, exports: ["Tooltip", "TooltipProvider"], kind: "overlay", viewport: { w: 360, h: 180 }, pad: "60px 130px", wait: 500,
  actions: [{ type: "hover", selector: "#stage button" }], props: { position: pos },
  node: () => <P.TooltipProvider delayDuration={0}><P.Tooltip label="Tooltip label" position={pos}><P.Button variant="gray">Hover me</P.Button></P.Tooltip></P.TooltipProvider>,
});
add({ id: "tooltip/with-keybinds", group: G, exports: ["Tooltip", "TooltipProvider", "Kbd"], kind: "overlay", viewport: { w: 360, h: 180 }, pad: "60px 130px", wait: 500,
  actions: [{ type: "hover", selector: "#stage button" }],
  node: () => <P.TooltipProvider delayDuration={0}><P.Tooltip label="New tab" keybinds={["⌘", "T"]}><P.Button variant="gray">Hover me</P.Button></P.Tooltip></P.TooltipProvider> });

const dropdownBody = (
  <>
    <P.DropdownMenu.Label>Actions</P.DropdownMenu.Label>
    <P.DropdownMenu.Item>Open</P.DropdownMenu.Item>
    <P.DropdownMenu.Item>Rename</P.DropdownMenu.Item>
    <P.DropdownMenu.Item disabled>Delete (disabled)</P.DropdownMenu.Item>
    <P.DropdownMenu.Separator />
    <P.DropdownMenu.CheckboxItem checked>Show hidden</P.DropdownMenu.CheckboxItem>
    <P.DropdownMenu.CheckboxItem checked={false}>Show sizes</P.DropdownMenu.CheckboxItem>
    <P.DropdownMenu.Separator />
    <P.DropdownMenu.RadioGroup value="name">
      <P.DropdownMenu.RadioItem value="name">Sort by name</P.DropdownMenu.RadioItem>
      <P.DropdownMenu.RadioItem value="date">Sort by date</P.DropdownMenu.RadioItem>
    </P.DropdownMenu.RadioGroup>
    <P.DropdownMenu.Sub><P.DropdownMenu.SubTrigger>More</P.DropdownMenu.SubTrigger></P.DropdownMenu.Sub>
  </>
);
const ddExports = ["DropdownMenu", "DropdownMenuRoot", "DropdownMenuTrigger", "DropdownMenuContent", "DropdownMenuItem", "DropdownMenuCheckboxItem", "DropdownMenuRadioItem", "DropdownMenuLabel", "DropdownMenuSeparator", "DropdownMenuGroup", "DropdownMenuPortal", "DropdownMenuSub", "DropdownMenuSubTrigger", "DropdownMenuSubContent", "DropdownMenuRadioGroup"];
add({ id: "dropdown-menu/open", group: G, exports: ddExports, kind: "overlay", viewport: { w: 360, h: 320 }, pad: "24px", wait: 400,
  node: () => <P.DropdownMenu.Root open><P.DropdownMenu.Trigger asChild><P.Button>Menu</P.Button></P.DropdownMenu.Trigger><P.DropdownMenu.Content align="start">{dropdownBody}</P.DropdownMenu.Content></P.DropdownMenu.Root> });
add({ id: "dropdown-menu/open-hover-item", group: G, exports: ddExports, kind: "overlay", viewport: { w: 360, h: 320 }, pad: "24px", wait: 400,
  actions: [{ type: "hover", selector: "[role=menuitem]:nth-of-type(2)" }],
  node: () => <P.DropdownMenu.Root open><P.DropdownMenu.Trigger asChild><P.Button>Menu</P.Button></P.DropdownMenu.Trigger><P.DropdownMenu.Content align="start">{dropdownBody}</P.DropdownMenu.Content></P.DropdownMenu.Root> });

// Dialogs: managed through dialogManager + useDialog + <Dialogs/>, exactly as the interface does.
function DialogDemo(props: any) {
  const dialog = P.useDialog(props);
  const form = useForm({ defaultValues: { name: "Documents" } });
  const v: string = props.variant;
  const extra: any = {};
  if (v === "description") extra.description = "Libraries hold your indexed files.";
  if (v === "danger") { extra.ctaDanger = true; extra.ctaLabel = "Delete"; extra.title = "Delete library"; }
  if (v === "cancel-btn") extra.cancelBtn = true;
  if (v === "loading") extra.loading = true;
  if (v === "icon") extra.icon = <Folder weight="bold" />;
  if (v === "hide-buttons") extra.hideButtons = true;
  if (v === "hide-header") extra.hideHeader = true;
  if (v === "submit-disabled") extra.submitDisabled = true;
  return (
    <P.Dialog form={form} dialog={dialog} title="Create library" ctaLabel="Create" onSubmit={form.handleSubmit(noop) as any} {...extra}>
      <P.Label>Name</P.Label>
      <P.Input {...form.register("name")} />
    </P.Dialog>
  );
}
function DialogScene({ variant }: { variant: string }) {
  useEffect(() => { void P.dialogManager.create((p: any) => <DialogDemo {...p} variant={variant} />); }, []);
  return <><P.Button>Behind the scrim</P.Button><P.Dialogs /></>;
}
for (const v of ["default", "description", "danger", "cancel-btn", "loading", "icon", "hide-buttons", "hide-header", "submit-disabled"]) add({
  id: `dialog/${v}`, group: G, exports: ["Dialog", "Dialogs", "dialogManager", "useDialog", "UseDialogProps"], kind: "overlay", viewport: { w: 520, h: 420 }, wait: 1500, props: { variant: v },
  node: () => <DialogScene variant={v} />,
});

function ToastScene({ kind }: { kind: string }) {
  useEffect(() => {
    const t: any = P.toast;
    if (kind === "plain") t("Library indexed");
    else t[kind]({ title: `Toast ${kind}`, body: "1,204 files added" });
    return () => { P.toast.dismiss(); };
  }, []);
  return <P.Toaster />;
}
for (const k of ["plain", "info", "success", "warning", "error"]) add({
  id: `toast/${k}`, group: G, exports: ["toast", "Toaster"], kind: "overlay", viewport: { w: 480, h: 200 }, wait: 1200, props: { kind: k },
  node: () => <ToastScene kind={k} />,
});

for (const pct of [0, 25, 60, 100]) add({ id: `progress-bar/percent-${pct}`, group: G, exports: ["ProgressBar"], width: 240, props: { percent: pct }, node: () => <P.ProgressBar percent={pct} /> });
add({ id: "progress-bar/pending", group: G, exports: ["ProgressBar"], width: 240, props: { pending: true }, node: () => <P.ProgressBar pending /> });

for (const c of ["unselected", "selected"]) add({
  id: `toggle-group/${c}`, group: G, exports: ["ToggleGroup"], states: ["default", "hover", "focus"], target: "button", props: { value: c === "selected" ? "b" : "none" },
  node: () => <P.ToggleGroup value={c === "selected" ? "b" : "a"} onChange={noop} options={[{ value: "a", label: "List" }, { value: "b", label: "Grid" }, { value: "c", label: "Media" }]} />,
});
add({ id: "toggle-group/disabled", group: G, exports: ["ToggleGroup"], props: { disabled: true }, node: () => <P.ToggleGroup disabled value="a" onChange={noop} options={[{ value: "a", label: "List" }, { value: "b", label: "Grid" }]} /> });

add({ id: "tab-bar/two-tabs", group: G, exports: ["TabBar", "TabBarItem"], width: 360, states: ["default", "hover"], target: "button",
  node: () => <P.TabBar><P.TabBarItem label="Home" active /><P.TabBarItem label="Documents" /></P.TabBar> });
add({ id: "tab-bar/closable", group: G, exports: ["TabBar", "TabBarItem"], width: 360,
  node: () => <P.TabBar trailing={<P.CircleButton size="sm" icon={Plus} />}><P.TabBarItem label="Home" active onClose={noop} /><P.TabBarItem label="Photos" /><P.TabBarItem label="Downloads" /></P.TabBar> });

add({ id: "shiny-button/size-default/glow-lg", group: G, exports: ["ShinyButton"], states: ["default", "hover"], pad: "40px", node: () => <P.ShinyButton>Download</P.ShinyButton> });
for (const s of ["default", "small"] as const) for (const g of ["lg", "sm", "none"] as const) add({
  id: `shiny-button/size-${s}/glow-${g}`, group: G, exports: ["ShinyButton"], states: ["default", "hover"], pad: "40px", props: { size: s, glow: g },
  node: () => <P.ShinyButton size={s} glow={g}>Download</P.ShinyButton>,
});
scenes.splice(scenes.findIndex((s) => s.id === "shiny-button/size-default/glow-lg"), 1); // listed again by the loop

// ───────────────────────── REST (the other exports) ─────────────────────────
G = "rest";
for (const v of ["default", "secondary", "outline", "accent", "success", "warning", "error", "destructive", "info"] as const) for (const s of ["sm", "default", "md"] as const) add({
  id: `badge/variant-${v}/size-${s}`, group: G, exports: ["Badge", "badgeVariants"], props: { variant: v, size: s }, node: () => <P.Badge variant={v} size={s}>Badge</P.Badge>,
});
for (const v of ["default", "info", "success", "warning", "error"] as const) for (const dot of [true, false]) add({
  id: `banner/variant-${v}/${dot ? "dot" : "no-dot"}`, group: G, exports: ["Banner", "bannerVariants"], width: 360, props: { variant: v, showDot: dot }, node: () => <P.Banner variant={v} showDot={dot}>Banner message</P.Banner>,
});
for (const v of ["gray", "danger", "info", "warning"] as const) add({
  id: `info-banner/variant-${v}`, group: G, exports: ["InfoBanner", "InfoBannerText", "InfoBannerSubtext"], width: 360, props: { variant: v },
  node: () => <P.InfoBanner variant={v} icon={<Info weight="bold" />}><P.InfoBannerText>Heads up</P.InfoBannerText><P.InfoBannerSubtext>Supporting text</P.InfoBannerSubtext></P.InfoBanner>,
});
for (const v of ["default", "dark"] as const) add({
  id: `card/variant-${v}`, group: G, exports: ["Card", "CardHeader", "CardTitle", "CardDescription", "CardContent", "CardFooter"], width: 320, props: { variant: v },
  node: () => <P.Card variant={v}><P.CardHeader><P.CardTitle>Card title</P.CardTitle><P.CardDescription>Description</P.CardDescription></P.CardHeader><P.CardContent>Body</P.CardContent><P.CardFooter>Footer</P.CardFooter></P.Card>,
});
add({ id: "layout/card-and-grid", group: G, exports: ["LayoutCard", "GridLayout"], width: 320, node: () => <P.GridLayout><P.LayoutCard>One</P.LayoutCard><P.LayoutCard>Two</P.LayoutCard></P.GridLayout> });
add({ id: "typography/headings", group: G, exports: ["CategoryHeading", "ScreenHeading"], node: () => <><P.ScreenHeading>Screen heading</P.ScreenHeading><P.CategoryHeading>Category heading</P.CategoryHeading></> });
add({ id: "divider/default", group: G, exports: ["Divider"], width: 200, node: () => <P.Divider /> });
add({ id: "loader/default", group: G, exports: ["Loader"], node: () => <P.Loader /> });
add({ id: "shortcut/default", group: G, exports: ["Shortcut"], node: () => <P.Shortcut chars="⌘K" /> });
add({ id: "kbd/default", group: G, exports: ["Kbd"], node: () => <P.Kbd>⌘</P.Kbd> });
for (const p of [0, 35, 75, 100]) add({ id: `circular-progress/progress-${p}`, group: G, exports: ["CircularProgress"], props: { progress: p },
  node: () => <P.CircularProgress radius={30} progress={p} strokeWidth={6} strokeColor="#2599FF" trackStrokeColor="#2e3042" /> });
for (const o of [false, true]) add({ id: `collapsible/${o ? "open" : "closed"}`, group: G, exports: ["Collapsible", "CollapsibleTrigger", "CollapsibleContent"], width: 240, states: ["default", "hover"], target: "button",
  node: () => <P.Collapsible open={o}><P.CollapsibleTrigger className="px-2 py-1 text-sm">Section</P.CollapsibleTrigger><P.CollapsibleContent className="px-2 py-1 text-xs text-ink-dull">Hidden content</P.CollapsibleContent></P.Collapsible> });
add({ id: "number-stepper/default", group: G, exports: ["NumberStepper"], width: 280, states: ["default", "hover"], target: "button", node: () => <P.NumberStepper value={5} onChange={noop} min={0} max={10} label="Count" description="How many" showProgress /> });
add({ id: "number-stepper/disabled", group: G, exports: ["NumberStepper"], width: 280, node: () => <P.NumberStepper value={5} onChange={noop} disabled label="Count" /> });
for (const a of [false, true]) add({ id: `space-item/${a ? "active" : "inactive"}`, group: G, exports: ["SpaceItem"], width: 200, states: ["default", "hover"], target: "button", props: { active: a },
  node: () => <P.SpaceItem icon={House} label="Home" active={a} right={<span className="text-xs text-ink-faint">12</span>} /> });
add({ id: "space-item/color-dot", group: G, exports: ["SpaceItem"], width: 200, node: () => <P.SpaceItem label="Red tag" color="#e5484d" /> });
for (const a of [false, true]) add({ id: `filter-button/${a ? "active" : "inactive"}`, group: G, exports: ["FilterButton"], states: ["default", "hover", "focus"], props: { active: a }, node: () => <P.FilterButton active={a} label="Kind"><Tag /></P.FilterButton> });
add({ id: "select-trigger-button/default", group: G, exports: ["SelectTriggerButton"], states: ["default", "hover", "focus"], node: () => <P.SelectTriggerButton placeholder="Select…" /> });
add({ id: "shiny-toggle/default", group: G, exports: ["ShinyToggle"], states: ["default", "hover"], target: "button", node: () => <P.ShinyToggle value="a" onChange={noop} options={[{ value: "a", label: "All", count: 12 }, { value: "b", label: "Images" }]} /> });
add({ id: "checkbox/native-unchecked", group: G, exports: ["CheckBox"], states: ["default", "focus"], node: () => <P.CheckBox /> });
add({ id: "checkbox/native-checked", group: G, exports: ["CheckBox"], node: () => <P.CheckBox defaultChecked /> });
add({ id: "checkbox/raw-radix", group: G, exports: ["CheckboxRoot", "CheckboxIndicator"], node: () => <P.CheckboxRoot checked className="size-4 rounded border border-app-line bg-accent"><P.CheckboxIndicator>✓</P.CheckboxIndicator></P.CheckboxRoot> });
add({ id: "text-area/default", group: G, exports: ["TextArea"], width: 240, states: ["default", "focus"], target: "textarea", node: () => <P.TextArea placeholder="Notes" /> });
add({ id: "text-area/filled", group: G, exports: ["TextArea"], width: 240, node: () => <P.TextArea defaultValue={"Line one\nLine two"} /> });
add({ id: "text-area/error", group: G, exports: ["TextArea"], width: 240, node: () => <P.TextArea error defaultValue="Bad" /> });
add({ id: "text-area/disabled", group: G, exports: ["TextArea"], width: 240, node: () => <P.TextArea disabled defaultValue="Disabled" /> });
add({ id: "search-input/default", group: G, exports: ["SearchInput"], width: 240, states: ["default", "focus"], target: "input", node: () => <P.SearchInput placeholder="Search" /> });
add({ id: "radio-group/second-selected", group: G, exports: ["RadioGroupRoot", "RadioGroupItem"], width: 280, states: ["default", "hover", "focus"], target: "[role=radio]",
  node: () => <P.RadioGroupRoot defaultValue="b"><P.RadioGroupItem value="a">Option A</P.RadioGroupItem><P.RadioGroupItem value="b">Option B</P.RadioGroupItem></P.RadioGroupRoot> });
add({ id: "radio-group/disabled-item", group: G, exports: ["RadioGroupRoot", "RadioGroupItem"], width: 280,
  node: () => <P.RadioGroupRoot defaultValue="a"><P.RadioGroupItem value="a">Option A</P.RadioGroupItem><P.RadioGroupItem value="b" disabled>Option B</P.RadioGroupItem></P.RadioGroupRoot> });
add({ id: "tabs/second-active", group: G, exports: ["TabsRoot", "TabsList", "TabsTrigger", "TabsContent"], width: 320, states: ["default", "hover", "focus"], target: "[role=tab]",
  node: () => <P.TabsRoot defaultValue="b"><P.TabsList><P.TabsTrigger value="a">General</P.TabsTrigger><P.TabsTrigger value="b">Library</P.TabsTrigger><P.TabsTrigger value="c">Network</P.TabsTrigger></P.TabsList><P.TabsContent value="b"><div className="p-3 text-sm">Library panel</div></P.TabsContent></P.TabsRoot> });
add({ id: "dialog-composable/open", group: G, exports: ["DialogRoot", "DialogPortal", "DialogOverlay", "DialogContent", "DialogHeader", "DialogFooter", "DialogTitle", "DialogDescription", "DialogClose", "DialogTrigger"], kind: "overlay", viewport: { w: 520, h: 320 }, wait: 500,
  node: () => <P.DialogRoot open><P.DialogContent><P.DialogHeader><P.DialogTitle>Composable dialog</P.DialogTitle><P.DialogDescription>Radix parts with SpaceUI classes.</P.DialogDescription></P.DialogHeader><P.DialogFooter><P.DialogClose asChild><P.Button>Close</P.Button></P.DialogClose></P.DialogFooter></P.DialogContent></P.DialogRoot> });
add({ id: "select-composable/open", group: G, exports: ["SelectRoot", "SelectTrigger", "SelectValue", "SelectContent", "SelectGroup", "SelectLabel", "SelectItem", "SelectSeparator"], kind: "overlay", viewport: { w: 320, h: 260 }, pad: "24px", width: 200, wait: 400,
  actions: [{ type: "click", selector: "[role=combobox]" }],
  node: () => <P.SelectRoot defaultValue="a"><P.SelectTrigger><P.SelectValue /></P.SelectTrigger><P.SelectContent><P.SelectGroup><P.SelectLabel>Group</P.SelectLabel><P.SelectItem value="a">Alpha</P.SelectItem><P.SelectItem value="b">Beta</P.SelectItem></P.SelectGroup><P.SelectSeparator /><P.SelectItem value="c">Gamma</P.SelectItem></P.SelectContent></P.SelectRoot> });
add({ id: "tooltip-composable/open", group: G, exports: ["TooltipRoot", "TooltipTrigger", "TooltipPortal", "TooltipContent"], kind: "overlay", viewport: { w: 360, h: 160 }, pad: "60px 100px", wait: 500,
  node: () => <P.TooltipProvider><P.TooltipRoot open><P.TooltipTrigger asChild><P.Button variant="gray">Trigger</P.Button></P.TooltipTrigger><P.TooltipPortal><P.TooltipContent>Composed content</P.TooltipContent></P.TooltipPortal></P.TooltipRoot></P.TooltipProvider> });
add({ id: "popover-composable/open", group: G, exports: ["PopoverRoot", "PopoverTrigger", "PopoverContent", "PopoverAnchor", "PopoverClose", "PopoverPortal"], kind: "overlay", viewport: { w: 360, h: 200 }, pad: "24px", wait: 400,
  node: () => <P.PopoverRoot open><P.PopoverAnchor asChild><P.Button>Anchor</P.Button></P.PopoverAnchor><P.PopoverContent className="p-3 text-sm">Composed popover<P.PopoverClose asChild><P.Button size="xs" className="ml-2">Close</P.Button></P.PopoverClose></P.PopoverContent></P.PopoverRoot> });

const cmItems = (
  <>
    <P.ContextMenu.Item icon={Copy} label="Copy" keybind="⌘C" />
    <P.ContextMenu.Item icon={Star} label="Favorite" variant="dull" />
    <P.ContextMenu.CheckboxItem label="Show hidden" checked />
    <P.ContextMenu.Separator />
    <P.ContextMenu.SubMenu label="More" icon={Folder} />
    <P.ContextMenu.Item icon={Trash} label="Delete" variant="danger" keybind="⌫" />
  </>
);
for (const hover of [false, true]) add({
  id: `context-menu/open${hover ? "-hover-item" : ""}`, group: G, exports: ["ContextMenu", "ContextMenuDivItem", "contextMenuClassNames", "contextMenuItemClassNames", "contextMenuSeparatorClassNames"], kind: "overlay", viewport: { w: 420, h: 300 }, pad: "24px", wait: 400,
  actions: [{ type: "contextmenu", selector: "#stage div" }, ...(hover ? [{ type: "hover" as const, selector: "[role=menuitem]:nth-of-type(1)" }] : [])],
  node: () => <P.ContextMenu.Root trigger={<div style={{ width: 160, height: 60, border: "1px dashed #666", display: "grid", placeItems: "center" }}>Right-click</div>}>{cmItems}</P.ContextMenu.Root>,
});
add({ id: "context-menu/div-item", group: G, exports: ["ContextMenuDivItem"], width: 200, node: () => <P.ContextMenuDivItem icon={Copy} label="Static item" keybind="⌘C" /> });
add({ id: "dropdown-headless/open", group: G, exports: ["Dropdown"], kind: "overlay", viewport: { w: 320, h: 220 }, pad: "24px", width: 200, wait: 400,
  actions: [{ type: "click", selector: "#stage [role=button]" }],
  node: () => <P.Dropdown.Root button={<P.Dropdown.Button>Menu</P.Dropdown.Button>}><P.Dropdown.Section><P.Dropdown.Item icon={Gear}>Settings</P.Dropdown.Item><P.Dropdown.Item selected>Selected</P.Dropdown.Item></P.Dropdown.Section><P.Dropdown.Separator /><P.Dropdown.Section><P.Dropdown.Item>Other</P.Dropdown.Item></P.Dropdown.Section></P.Dropdown.Root> });
add({ id: "resizable/panel-and-handle", group: G, exports: ["Resizable", "ResizablePanel", "ResizableHandle", "useResizableContext"], width: 320,
  node: () => <P.Resizable axis="x" initial={120} min={80} max={200}><div style={{ display: "flex", height: 60, position: "relative" }}><P.ResizablePanel className="bg-app-box" /><P.ResizableHandle /><div className="flex-1 bg-app-selected" /></div></P.Resizable> });
function ErrorScene({ variant }: { variant: any }) {
  const form = useForm<{ name: string }>();
  useEffect(() => { form.setError("name", { message: "Name is required" }); }, []);
  return <P.Form form={form}><div style={{ width: 280 }}><P.ErrorMessage name="name" variant={variant} className="" /></div></P.Form>;
}
for (const v of ["default", "large"]) add({ id: `form-error/variant-${v}`, group: G, exports: ["Form", "ErrorMessage", "errorStyles"], wait: 600, props: { variant: v }, node: () => <ErrorScene variant={v} /> });

// Exports with no pixels of their own. Anything not rendered by a scene must be listed here.
export const nonVisual: Record<string, string> = {
  UseDialogProps: "TypeScript type only (no runtime export); dialog scenes exercise it via useDialog",
  tw: "class-merging factory (utils.tsx); output is whatever component it wraps",
  z: "zod re-export",
  TOAST_TIMEOUT: "constant (4000 ms)",
  ModifierKeys: "enum", EditingKeys: "enum", UIKeys: "enum", NavigationKeys: "enum",
  modifierSymbols: "data table (key glyphs per OS); consumed by Kbd/Shortcut callers",
  keySymbols: "data table (key glyphs per OS)",
  useContextMenuContext: "hook, no output",
  selectStyles: "cva class factory; rendered through Select",
  selectPillStyles: "cva class factory; rendered through SelectPill",
  circleButtonStyles: "cva class factory; rendered through CircleButton",
  SelectScrollUpButton: "only rendered by Radix when the list overflows",
  SelectScrollDownButton: "only rendered by Radix when the list overflows",
  TopBarButton: "alias of CircleButton (circle-button/* scenes)",
  TopBarButtonGroup: "alias of CircleButtonGroup (circle-button-group/* scenes)",
};

export { scenes };
