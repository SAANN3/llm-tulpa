# Frontend agent rules (`frontend/`)

Repo-wide rules and working agreement live in [`../AGENTS.md`](../AGENTS.md). This file covers React/TypeScript conventions and UI verification.

## Structure & naming
- **File and folder names are kebab-case** (`chat-entry.tsx`, `use-messages.ts`); components inside files are `PascalCase`, hooks are `useX`.
- **API layer mirrors backend routes 1:1:** one file per endpoint under `src/api/<domain>/`, shared request/response types in that folder's `types.ts`.
- Split large pages/components by responsibility (e.g. `pages/setup/steps/` has one hook/file per step; `components/blueprint-editor/` splits graph pieces).

## UI, theming & popups
- **Use primitives** (`Div`, `Label`, `Button`, `Input`, `Select`, `Checkbox`, ... in `src/components/primitives/`) instead of raw HTML tags unless no primitive fits.
- **No literal colors in styles, code highlighting, or charts.** Use theme CSS variables (`--color-primary`, `--color-secondary`, `--color-tertiary`, `--color-surface`, `--color-border`, `--color-danger`, ... in `src/styles/variants.scss`). Theme files in `src/themes/` set only the three palette colors. Code highlighting uses `src/utils/code-theme.ts`; charts/heatmaps use `var(--color-tertiary)` / `color-mix`. Read [`frontend/THEMING.md`](./THEMING.md) before editing themes or variants.
- **Popups share one base.** Overlays use `src/components/popups/base/popup.tsx` (dialog: required `title`, min size, spaced rows; menu: unframed at a point) and siblings (`PopupActions`, `ContextMenu`, `ConfirmPopup`, `InputPopup`). Do not inline `<Popup>` with a hand-made frame on a page. `WindowsPopup` (draggable/resizable preview windows) is the one exception; it still uses `Frame` and `useWindowTools`.
- **`Frame` & keyboard layers.** Dialogs and pages use `src/components/frame.tsx`: pass `tabs` for numbered top tabs (keys 1-9) and always pass `actions` (`[]` when only Escape applies) so the bottom keybar stays truthful. Route key handling through `src/hooks/use-key-layer.ts` so only the topmost layer listens.

## Auth, routing & diagnostics
- **Protected resources go through axios.** Browsers do not attach `Authorization` on `<img src>`, `<video src>`, or `<a href>`; fetch with axios and render a `blob:` URL (see `src/hooks/use-file-blob-url.ts`, `src/api/files/download.ts`).
- **Session rules.** Only `401` ends a session; network errors and 5xx keep it and retry. Never call `window.location.assign` for in-app navigation — update state and let route guards / `<Navigate>` redirect.
- **UI mirrors, backend decides.** Hide owner-only controls from non-owners, but rely on backend `OwnerUser` enforcement. Confirm destructive actions with `ConfirmPopup`, never `window.confirm`.
- **View state lives in the URL path.** Store page tabs and ranges as route segments (`/stats/speed/7d`), not query params or local-only state; switch with `navigate(..., {replace: true})` so Back skips tab clicks.
- **Diagnostics use `debugLog`.** Use `debugLog(scope, ...)` / `useDebug()` from `src/utils/debug.ts` (surfaced in `components/debug-panel.tsx` when Settings -> Debug is on). Leave no bare `console.log` calls and add no per-feature debug switches.

## Character-grid canvas (`src/tui-engine/`)
- Read the header comment in [`src/tui-engine/index.ts`](./src/tui-engine/index.ts) before adding a widget; copy `primitives/scanner-bar.ts` + `react/tui-scanner-bar.tsx`.
- Keep one shared options interface with defaults only in the widget's `configure()`, named constants for non-obvious numbers, one scale per option, no unused options, and layout drawn from `w`/`h` (no manual resize code). Animated widgets need `TuiRenderMode.Continuous`.
- Do not change `core/` or add widgets to pages unless asked; `core/scene.ts` also drives animated backgrounds, so verify background frames remain unchanged after any `core/` edit.

## Build & UI verification
- Run **both** `npx tsc -b` and `npm run build` (`tsc` ignores `.scss`/asset imports that can break Vite/Docker builds) and `npx oxlint` (add zero warnings to the current baseline of 3).
- Drive UI changes in a real browser (Playwright against a dev server on its own port or the deployed container) and inspect screenshots for visual work.
- **Playwright tips for this UI:**
  - Launch system Chromium if Python Playwright's bundled browser mismatches: `executable_path='/usr/bin/chromium'`, `args=['--no-sandbox']`.
  - Dev backend CORS allows only origins ending in `:5173`; add `--disable-web-security` when driving a second dev server (e.g. `:5174`).
  - Mock backend when needed via `page.route('http://localhost:3000/api/**', ...)` + `localStorage.setItem('auth_token', ...)`; use a throwaway `temp-harness.html` + `src/temp-harness.tsx` for isolated component checks (delete both afterwards).
  - Section headings are CSS-uppercased (`inner_text` returns uppercase — compare case-insensitively). Prefer `get_by_role('button', name='...', exact=True)` over substring `text=...`. Scope setup wizard inputs by placeholder (all steps stay mounted). Wait with `page.wait_for_timeout`, not `time.sleep`.
