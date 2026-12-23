# HRN-3 defect candidates

**Defect candidates for the parity intent register. Native must not reproduce them.** These 74 scenes use class tokens that no stylesheet rule matches, so React renders them without the intended style. The "likely intended style" column is inferred from the token name and is a candidate only. This file does not edit the intent register (PR #3466).

| Scene id | Component | Dead classes | Likely intended style |
|---|---|---|---|
| `button/variant-default/size-lg` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-subtle/size-lg` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-outline/size-lg` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-dotted/size-lg` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-gray/size-lg` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-accent/size-lg` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-colored/size-icon` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-colored/size-lg` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90`, `text-md` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover; Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-colored/size-md` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-colored/size-sm` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-colored/size-xs` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-bare/size-lg` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-default/size-lg/disabled` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-subtle/size-lg/disabled` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-outline/size-lg/disabled` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-dotted/size-lg/disabled` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-gray/size-lg/disabled` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-accent/size-lg/disabled` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-colored/size-icon/disabled` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-colored/size-lg/disabled` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90`, `text-md` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover; Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-colored/size-md/disabled` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-colored/size-sm/disabled` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-colored/size-xs/disabled` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-bare/size-lg/disabled` | Button | `text-md` | Medium body text size (between text-sm and text-base); no `md` size exists in the theme |
| `button/variant-colored/rounding-none` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-colored/rounding-left` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-colored/rounding-right` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-colored/rounding-both` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `button/variant-colored/rounding-full` | Button | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `circle-button/variant-default/size-sm` | CircleButton | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `circle-button/variant-default/size-md` | CircleButton | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `circle-button/variant-default/size-lg` | CircleButton | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `circle-button/variant-default/with-label` | CircleButton | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `circle-button/disabled` | CircleButton | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `circle-button-group/three` | CircleButtonGroup | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `input/error` | Input | `border-red-500`, `focus-within:border-red-500`, `focus-within:ring-red-400/30` | Red error border; Red error border while focused; Soft red focus ring on error |
| `input/icon-left` | Input | `text-gray-350` | Mid grey text between gray-300 and gray-400 |
| `input/icon-right` | Input | `text-gray-350` | Mid grey text between gray-300 and gray-400 |
| `search-bar/empty` | SearchBar | `placeholder:text-sidebar-inkFaint` | Faint sidebar ink placeholder colour (token is `sidebar-ink-faint`) |
| `search-bar/filled` | SearchBar | `placeholder:text-sidebar-inkFaint`, `text-sidebar-inkDull` | Faint sidebar ink placeholder colour (token is `sidebar-ink-faint`); Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `radix-checkbox/unchecked` | RadixCheckbox | `border-gray-300/10` | Subtle 10% gray border |
| `radix-checkbox/checked` | RadixCheckbox | `border-gray-300/10` | Subtle 10% gray border |
| `radix-checkbox/indeterminate` | RadixCheckbox | `border-gray-300/10` | Subtle 10% gray border |
| `radix-checkbox/disabled` | RadixCheckbox | `border-gray-300/10` | Subtle 10% gray border |
| `select-pill/variant-sidebar/size-sm` | SelectPill | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `select-pill/variant-sidebar/size-md` | SelectPill | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `select-pill/variant-sidebar/size-lg` | SelectPill | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `dialog/danger` | Dialog | `active:bg-opacity-100`, `hover:bg-opacity-90` | Background reaches full opacity while pressed; Background dims to 90% opacity on hover |
| `toast/success` | toast | `text-green-500` | Green success text |
| `toast/warning` | toast | `text-yellow-500` | Yellow warning text |
| `toast/error` | toast | `text-red-500` | Red error text |
| `tab-bar/closable` | TabBar | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `info-banner/variant-danger` | InfoBanner | `bg-red-500/10`, `border-red-500/30`, `text-red-500` | Faint red error background; Faint red error border; Red error text |
| `info-banner/variant-warning` | InfoBanner | `bg-yellow-500/10`, `border-yellow-500/30`, `text-yellow-500` | Faint yellow warning background; Faint yellow warning border; Yellow warning text |
| `loader/default` | Loader | `icon-loading` | Loading-icon animation hook (no rule defined) |
| `shortcut/default` | Shortcut | `font-ink-dull` | Dull ink text colour (`text-ink-dull`); `font-` is the wrong utility |
| `circular-progress/progress-0` | CircularProgress | `track-stroke` | Progress-track stroke colour/width |
| `circular-progress/progress-35` | CircularProgress | `track-stroke` | Progress-track stroke colour/width |
| `circular-progress/progress-75` | CircularProgress | `track-stroke` | Progress-track stroke colour/width |
| `circular-progress/progress-100` | CircularProgress | `track-stroke` | Progress-track stroke colour/width |
| `collapsible/closed` | Collapsible | `data-[state=closed]:animate-collapsible-up`, `data-[state=open]:animate-collapsible-down` | Collapse animation when closing; Expand animation when opening |
| `collapsible/open` | Collapsible | `data-[state=closed]:animate-collapsible-up`, `data-[state=open]:animate-collapsible-down` | Collapse animation when closing; Expand animation when opening |
| `space-item/inactive` | SpaceItem | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `space-item/color-dot` | SpaceItem | `text-sidebar-inkDull` | Dull sidebar ink colour (token is `sidebar-ink-dull`) |
| `checkbox/native-unchecked` | CheckBox | `border-gray-300` | Gray border |
| `checkbox/native-checked` | CheckBox | `border-gray-300` | Gray border |
| `text-area/error` | TextArea | `border-red-500`, `focus-within:border-red-500`, `focus-within:ring-red-400/30` | Red error border; Red error border while focused; Soft red focus ring on error |
| `search-input/default` | SearchInput | `text-gray-350` | Mid grey text between gray-300 and gray-400 |
| `radio-group/second-selected` | RadioGroupRoot | `focus-visible:ring-opacity-75` | Focus ring at 75% opacity |
| `radio-group/disabled-item` | RadioGroupRoot | `focus-visible:ring-opacity-75` | Focus ring at 75% opacity |
| `context-menu/open` | ContextMenu | `dark:text-red-400`, `group-radix-highlighted:bg-red-500`, `text-red-600` | Lighter red text in dark theme; Red background when menu item highlighted (destructive); Darker red text |
| `context-menu/open-hover-item` | ContextMenu | `dark:text-red-400`, `group-radix-highlighted:bg-red-500`, `text-red-600` | Lighter red text in dark theme; Red background when menu item highlighted (destructive); Darker red text |
| `form-error/variant-default` | Form | `bg-red-800/40`, `border-red-500/40` | Dark red 40% background; Red 40% border |
| `form-error/variant-large` | Form | `bg-red-800/40`, `border-red-500/40` | Dark red 40% background; Red 40% border |
