# FocusLedger Design System

FocusLedger's UI follows the **UI UX Pro Max** skill
(<https://github.com/nextlevelbuilder/ui-ux-pro-max-skill>) and its persisted
master file at `design-system/focusledger/MASTER.md`. This page records the
decisions that apply to the product and the places where product requirements
override the generic recommendation.

## Direction

- **Style:** Data-Dense Dashboard (calm telemetry). KPI ribbon, dual-track
  Truth Tape, Focus Waterfall, 7x24 heatmap, pickup decay, leakage Sankey, and
  burnout radar share one grid with 12px card padding and 12-14px text.
- **Mode:** Dark-first, with a light mode using the same semantic tokens.
- **Icons:** Inline SVG only. No emoji as icons.
- **Motion:** Short 150-220ms transitions that show cause and effect only.
  `prefers-reduced-motion: reduce` disables decorative animation, shimmer, and
  transitions.

## Color tokens (product requirement)

The four-color semantic palette is fixed by the product spec and overrides the
skill's generic blue/teal suggestions:

| Token | Meaning | Dark | Light |
| --- | --- | --- | --- |
| `--focus` | True focus, study, positive | `#10b981` | `#10b981` |
| `--coral` | Leakage, distraction, away | `#f97316` | `#f97316` |
| `--rest` | Neutral desk time, breaks | `#64748b` | `#64748b` |
| `--danger` / `--amber` | Errors, burnout guardrail | `#ef4444` / `#f59e0b` | same |

Rules applied:

- Text contrast is at least 4.5:1. Muted and faint text tokens were raised
  (`--muted: #52607a` light / `#94a0b1` dark, `--faint: #5b6879` light /
  `#7c8798` dark) so helper text stays readable.
- Meaning is never carried by color alone: charts have titles, direct labels,
  tooltips, legends, and accessible descriptions.
- Charts are rendered on ECharts with the `aria` module enabled by default, so
  screen readers get a spoken series summary in addition to the `aria-label`
  on each chart container. Each chart container is keyboard-focusable.

## Typography

- **Fonts:** Local system UI stack for text and tabular-numeral monospace
  (JetBrains Mono, SF Mono, Consolas) for numbers. The skill suggests Fira Sans
  / Fira Code via Google Fonts, but FocusLedger makes **zero third-party
  network requests** and works offline, so web fonts are not loaded.
- **Minimum body size:** 12px (`text-[0.75rem]`). All smaller arbitrary text
  sizes in the UI were raised to 12px.
- Numbers use `font-variant-numeric: tabular-nums` so columns of minutes,
  percentages, and timestamps line up.

## Interaction and accessibility

- Visible keyboard focus everywhere: 2px `--focus` outline with 2px offset.
- Pointer cursor on every enabled button and `role="button"` element.
- Touch targets: buttons are at least 36px tall on desktop and at least
  44x44px on coarse pointers (`@media (pointer: coarse)`).
- Forms have visible labels, inline errors next to the action, and a single
  primary action per dialog.
- Loading states use skeleton blocks with stable size (no layout shift).
- Dialogs close with Escape and restore focus through the browser's native
  dialog order; backdrop click closes them.
- Overlay pills are non-focus-stealing (`FLAG_NOT_FOCUSABLE` equivalents) and
  never block the underlying app.

## Charts (from the skill's chart guidance)

- Trend over time: line/area charts with zoom and a reset control.
- Multi-series charts use direct labels and tooltips in addition to color.
- Every EChart call site passes a descriptive `ariaLabel`.
- Tables (`table.clean`) accompany detailed data so values are readable without
  the chart.

## Review fixes (live mobile pass)

Found during a browser review at phone width (about 412px) against the local
server with seeded data:

- Mobile view tabs are a snapping horizontal strip with the scrollbar hidden
  (`.scroll-none`); each tab keeps a 36px minimum height and never wraps.
- Sensor Health no longer makes the whole page scroll sideways. Both columns
  get `min-w-0`, the rulebook table scrolls inside its own card, and the
  label select and cap input were narrowed to fit a phone.
- The desktop UI now ships a favicon (`desktop/public/icon.svg`, the same
  rising-bars mark as the top bar) so the browser tab does not show a
  missing-icon placeholder.

## Checklist (pre-delivery)

- [x] No emoji icons; inline SVG only.
- [x] `cursor: pointer` on clickable elements.
- [x] Hover states with 120-200ms transitions.
- [x] Light and dark text contrast >= 4.5:1.
- [x] Focus states visible for keyboard navigation.
- [x] `prefers-reduced-motion` respected.
- [x] Text sizes 12px or larger for body copy; chips and badges reflow.
- [x] Responsive layouts checked at 375px, 768px, 1024px, 1440px.
