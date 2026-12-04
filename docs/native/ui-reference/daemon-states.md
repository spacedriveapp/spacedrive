# Daemon states, errors and auxiliary windows

Part of the [React UI reference](README.md). What the app shows while the daemon starts or is gone, the error boundary, the Orb, the auxiliary windows, and the Daemon route.

Replicate items are numbered `R-DMN-n` and known gaps `G-DMN-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Daemon route (`/daemon`) in the web build | ![daemon, dark](shots/daemon--dark.webp) | ![daemon, light](shots/daemon--light.webp) |
| Web build with the daemon stopped: no overlay, "Select Library", Home stuck loading | ![daemon-stopped, dark](shots/daemon-stopped--dark.webp) | ![daemon-stopped, light](shots/daemon-stopped--light.webp) |

## 15. Daemon states, error boundary, Orb

### Looks

Startup overlay (Tauri, while `isStarting`): spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonStartupOverlay.tsx:8-98@5bb883a.

- Fixed full window, z 9999, pure black background, fades in and out over 0.6s ease-in-out.
- Center: a 256px square that scales from 0.8 and fades in (0.6s ease-out). Inside: the BallBlue image (@sd/assets/images) inset 8% behind, and the WebGL Orb (palette "blue", hue 0, hover intensity 0, no rotate on hover, forced hover state) inset 15% in front.
- Bottom right (24px from the edges): a 20px spinning CircleNotch in white, then "Starting Spacedrive" (text-lg bold white) over "v<version>" (text-sm white/50), with " (dev)" appended in dev builds. Slides in from 10px right after 0.3s. The version comes from the platform, falling back to "2.0.0" initially or "2.0.0-pre.1" if the call fails.

Orb: an ogl WebGL fragment shader filling its container. Blue palette base colors (0.22, 0.48, 0.996), (0.298, 0.69, 0.96), (0.04, 0.065, 0.52); purple palette (0.612, 0.263, 0.996), (0.298, 0.761, 0.914), (0.063, 0.078, 0.6). Hover eases toward its target by 10% per frame; with rotate on hover it spins at 0.3 rad/s. spacedriveapp/spacedrive-interface:packages/interface/src/components/Orb.tsx:6-20, 182@5bb883a-310.

Disconnected overlay (Tauri, daemon not connected and not starting): spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonDisconnectedOverlay.tsx:35-215@5bb883a.

- Fixed full window, z 9999, `bg-black/50` with `backdrop-blur-lg`, 0.2s fade.
- Top right (16px): two status pills (rounded-full, border-app-line, bg-app-box, px 12, py 6, text-xs medium): an 8px pulsing dot (yellow "Starting...", green "Connected", red "Disconnected"), and a dot (accent "Persistent" when installed as a service, gray-500 "Temporary").
- Center card: max width 896px, gap 32px, rounded-lg, border app-line, padding 32px, shadow-2xl. Left column: FolderNoSpace.webp 128px, "Daemon Disconnected" (text-2xl bold), explanation (text-sm dull, max-w-xs), a checkbox "Install as persistent service", and buttons "Help" (gray) and "Restart Daemon" (accent; "Starting daemon..." and disabled while checking). Right column (320px, bordered, padding 16px): "CLI Commands" caption and five commands in accent code with dull descriptions and a hover-revealed copy button: "sd start", "sd start --foreground", "sd stop", "sd restart", "sd daemon install".

Daemon manager route (/daemon): spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:12-260@5bb883a. Heading "Daemon Manager", "Control the Spacedrive daemon process"; Status card (Checking.../Running/Stopped with CircleNotch, Check or Warning in faint, green-500 or red-500; Socket Path, Server URL, Started by App; "Refresh Status" accent button); Settings card with "Auto-start Daemon" and "Run in Process" toggles; a macOS Background Items notice with "Open System Settings →"; green "Start Daemon" and red "Stop Daemon" buttons (Stop disabled unless the app started the daemon).

Error boundary (Tauri root only): full screen bg-app, centered card (max-w-2xl, rounded-lg, border, bg-app-box, padding 32px, shadow-lg): "Something went wrong" (text-2xl bold), "The application encountered an error. Please try restarting.", a "Error details" disclosure with the error and stack in a pre, and "Reload Application" (accent) which reloads the page. spacedriveapp/spacedrive-interface:packages/interface/src/components/ErrorBoundary.tsx:11-83@5bb883a, spacedriveapp/spacedrive-interface:apps/tauri/src/main.tsx:7-13@5bb883a.

### Behavior

1. Tauri starts with isConnected false and isStarting true; web is always connected. spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useDaemonStatus.ts:12-24@5bb883a.
2. It checks status immediately and then every 3 seconds (forever, even when connected), checks whether the daemon is installed as a service, and listens to daemon-connected, daemon-disconnected and daemon-starting platform events. spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useDaemonStatus.ts:26-157@5bb883a.
3. Once connected, isStarting stays false for the session, so a later disconnect shows the disconnected overlay, not the startup overlay. A daemon-starting event shows the startup overlay only if the app never connected. spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useDaemonStatus.ts:23-24, 80@5bb883a-107.
4. While disconnected the whole shell is unmounted (spacedriveapp/spacedrive-interface:packages/interface/src/Shell.tsx:137-147@5bb883a), so tab state in memory is rebuilt from localStorage on reconnect.
5. Restart Daemon calls platform.startDaemonProcess. The checkbox installs or uninstalls the service and reverts if the call fails. spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonDisconnectedOverlay.tsx:135-177@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useDaemonStatus.ts:159-190@5bb883a.
6. Copy buttons write the command text to the clipboard. spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonDisconnectedOverlay.tsx:16-18@5bb883a.

### Source

| Part | Citation |
|---|---|
| Status hook | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useDaemonStatus.ts:1-197@5bb883a |
| Startup overlay | spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonStartupOverlay.tsx:1-98@5bb883a |
| Disconnected overlay | spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonDisconnectedOverlay.tsx:1-215@5bb883a |
| Daemon route | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:1-260@5bb883a |
| Orb | spacedriveapp/spacedrive-interface:packages/interface/src/components/Orb.tsx:1-319@5bb883a |
| Error boundary | spacedriveapp/spacedrive-interface:packages/interface/src/components/ErrorBoundary.tsx:1-83@5bb883a |

### Wire ops

None. All of it goes through platform (Tauri commands): getDaemonStatus, startDaemonProcess, stopDaemonProcess, checkDaemonInstalled, installDaemonService, uninstallDaemonService, openMacOSSettings, getAppVersion, and the three daemon events. spacedriveapp/spacedrive-interface:packages/interface/src/contexts/PlatformContext.tsx:103-142@5bb883a.

### Replicate

- **R-DMN-1** [15] Desktop startup: black full-window splash with the blue ball and animated orb, "Starting Spacedrive" and version at bottom right, until the daemon connects; fade 0.6s.
- **R-DMN-2** [15] Desktop disconnect after a successful start: blurred dark overlay with the status pills, card, service checkbox, Restart Daemon and the CLI command list.
- **R-DMN-3** [15] Poll daemon status every 3s as a fallback to events.
- **R-DMN-4** [15] Root error screen with the exact copy and Reload Application.

### Known gaps

- **G-DMN-1** CLI commands say "sd ...", but the shipped CLI binary is sd-cli (spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/tauri.conf.json:66@5bb883a bundles sd-daemon and sd-cli; AGENTS.md names sd-cli). Gap; flag before copying the strings.
- **G-DMN-2** "Help" button has no handler (spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonDisconnectedOverlay.tsx:168@5bb883a). Dead control.
- **G-DMN-3** Daemon manager toggles (Auto-start, Run in Process) are local state only, and the route is unreachable from the UI. Gap.
- **G-DMN-4** Status polling continues every 3s while connected. Gap (wasteful), list only.
- **G-DMN-5** Version fallbacks "2.0.0" and "2.0.0-pre.1" can show a wrong version. Gap.
- **G-DMN-6** The overlays use the dark black styling on every theme. Replicate.
- **G-DMN-7** Web has no equivalent of either overlay or the error boundary.

### States to compare in the React app

- Desktop only: startup splash (launch the desktop app cold).
- Desktop only: disconnected overlay (stop the daemon with sd-cli while the app runs).
- /daemon route in the web build (renders, but its data calls are Tauri-only; web reports running).

## 16. Auxiliary and demo windows

### Looks and behavior

| Component | What it is | Status | Source |
|---|---|---|---|
| FloatingControls | tiny always-on-top pill (bg-black/80, blur, white/10 border) with a red stop button that calls alert("Stop!") and a gray × that closes the window | demo | spacedriveapp/spacedrive-interface:packages/interface/src/windows/FloatingControls.tsx:7-41@5bb883a |
| Spacedrop | black window with 50 twinkling stars, a top bar (Close, "<n> Devices", Share pills) and a grid of people cards (64px initials avatar, online pulse dot); Tauri feeds 8 hard-coded sample people | prototype, reachable from View > Spacedrop (Cmd+Shift+S) | spacedriveapp/spacedrive-interface:packages/interface/src/windows/Spacedrop.tsx:18-176@5bb883a, spacedriveapp/spacedrive-interface:apps/tauri/src/routes/Spacedrop.tsx:3-20@5bb883a, spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:1810-1811, 1992-1998@5bb883a |
| DemoWindow | developer libraries view with window-open buttons | exported, mounted nowhere | spacedriveapp/spacedrive-interface:packages/interface/src/windows/DemoWindow.tsx:245@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/index.tsx:9@5bb883a |
| Popout inspector, job manager, quick preview windows | see section 1 | live | spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:245-292@5bb883a |

### Source

As tabled.

### Wire ops

DemoWindow reads libraries with stats and all events (spacedriveapp/spacedrive-interface:packages/interface/src/windows/DemoWindow.tsx:26-39@5bb883a). None for the others.

### Replicate

- **R-DMN-5** [16] Popout inspector and job manager windows only. Do not port FloatingControls, Spacedrop sample data or DemoWindow.

### Known gaps

- **G-DMN-8** Spacedrop shows fake people and non-functional Share. Do not replicate.

### States to compare in the React app

- None for the web build.

## 11. Daemon (`/daemon`)

This section is brief. [shell.md](shell.md) covers daemon connection states and the startup screens.

### Looks

- Page `flex flex-col h-full p-6 gap-6 text-ink` with "Daemon Manager" (`text-2xl font-semibold`) and "Control the Spacedrive daemon process" (spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:96-105@5bb883a).
- Status card `bg-app-box border border-app-line rounded-lg p-4` (lines 108-157):
  - The "Status" heading is on the left. On the right is a 20 px filled icon with text: CircleNotch spinning and "Checking..." in `text-ink-faint`, Check and "Running" in `text-green-500`, or Warning and "Stopped" in `text-red-500`.
  - An optional red error box.
  - Rows "Socket Path:", "Server URL:" (mono `text-xs`, "N/A" when missing) and "Started by App:" ("Yes" or "No").
  - A full-width accent "Refresh Status" button.
- Settings card (lines 160-208): two hand-built toggles (44×24 px track, `bg-accent` or `bg-app-line`, 16 px white knob) for "Auto-start Daemon" ("Start daemon automatically when app launches") and "Run in Process" ("Run daemon in the app process (fallback if background permission denied)").
- macOS notice (lines 211-229), `bg-sidebar-box border-sidebar-line`:
  - a yellow Warning icon and the title "macOS Background Items"
  - the text "On macOS, running background processes requires permission. If the daemon fails to start automatically, check System Settings → General → Login Items & Extensions and allow Spacedrive to run in the background."
  - a link "Open System Settings →"
- Actions (lines 232-257):
  - A green "Start Daemon" (Power icon; "Starting..." with a spinner). It is disabled while running, starting or loading.
  - A red "Stop Daemon" ("Stopping..."). It is disabled unless the daemon is running and was started by the app.

### Behavior

- Every action goes through the platform: `getDaemonStatus`, `startDaemonProcess`, `stopDaemonProcess` and `openMacOSSettings`. If the platform does not provide one, its function returns early (spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:26-80@5bb883a). There are no wire ops.
- The two toggles are local `useState` only. They are never read or saved (lines 17-18, 172-205).

### Source

| What | File:line |
|---|---|
| Route | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:123-126@5bb883a |
| Page | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:12-260@5bb883a |

### Wire ops

None. It uses the platform bridge only (`usePlatform()`, PI/contexts/PlatformContext).

### Replicate

- [ ] **R-DMN-6** Status card, settings toggles, macOS notice and Start/Stop buttons, with the copy above.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-DMN-9** On a platform without `getDaemonStatus` (web), `isLoading` never becomes false, so the page spins on "Checking..." forever and Start/Stop stay disabled. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:15, 26-27@5bb883a | known gap |
| **G-DMN-10** The toggles are local only and do nothing. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:17-18@5bb883a | replicate-as-is or drop (maintainer decision) |
| **G-DMN-11** The macOS notice shows on every platform. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:211-229@5bb883a | replicate-as-is |
| **G-DMN-12** Uses `bg-sidebar-box`/`border-sidebar-line` inside a content page. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:211@5bb883a | replicate-as-is |

### States to compare in the React app

- `/daemon` in the web build (it shows the stuck "Checking..." state). On Tauri desktop it shows Running.
