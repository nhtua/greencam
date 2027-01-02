---
type: process
summary: Index and reading order for the 2027 GreenCam OSS macOS Tahoe (Quiet Broadcast Desk) UI redesign documentation, visual references, technical spec, and parallel implementation plan
status: drafting
date: 2027-01-01
---

# 2027 UI Redesign — GreenCam OSS (`Quiet Broadcast Desk`)

This directory owns the UI/UX redesign specification, exported `1440×900` Stitch PNG references, technical implementation specification, and parallel wave implementation plan for **GreenCam OSS** targeting macOS 26 Tahoe (Apple Mac App Store), Windows 11, and Linux. Repo-wide document rules live in [`../README.md`](../README.md); contributor gates and engineering boundaries live in [`../../AGENTS.md`](../../AGENTS.md).

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`../../DESIGN.md`](../../DESIGN.md) | `ui-ux` | Canonical design system tokens: WCAG 2.1 AA–verified Light (`#F3F2ED`) & Soft Smoked-Glass Dark (`#1B1C1F`) palettes, 2.5D elevation recipes, typography, concentric radii, padding floors, and Mac App Store HIG rules |
| [`ui-ux-2027-redesign.md`](ui-ux-2027-redesign.md) | `ui-ux` | Complete UX redesign guide: Apple Mac App Store compliance matrix, edition gating, Stitch screen index, component reconstruction map, 9 dynamic interaction flows & state diagrams, keyboard/VoiceOver map, and Option 1 architecture ruling |
| [`spec.md`](spec.md) | `spec` | Implementation-ready technical specification: 8 technical decisions (TD-1 – TD-8), frozen cross-crate contracts (`greencam-io::shell`, `AppearanceMode`, `ThemePalette`, `widgets/`), zero-extra-pass 2.5D rendering, and verification gates |
| [`plan.md`](plan.md) | `plan` | Dependency-ordered parallel implementation plan: 16 atomic tasks across 5 waves (Wave 0 → Waves A–D) with strictly disjoint file ownership, checkpoints, and risk mitigations |
| [`results.md`](results.md) | `research` | Wave D Task 16 verification results: `ui_delta` benchmark numbers vs budget, exit gate pass counts, and pending 3-OS hardware visual QA checklist |
| [`references/00-design-system.png`](references/00-design-system.png) | asset | Visual Design System board — Light & Soft Smoked-Glass Dark palettes, WCAG ratios, typography ladder, concentric radii, brand mark, and 2.5D component specimens (`1440×1220`) |
| [`references/01-main-studio-light.png`](references/01-main-studio-light.png) | asset | Main Studio — Light Mode, 3-zone toolbar, recessed `#000000` stage, `#4 Virtual Background` Inspector + Cutout Edge, bottom Diagnostics strip (`1440×900`) |
| [`references/02-main-studio-dark-diagnostics.png`](references/02-main-studio-dark-diagnostics.png) | asset | Main Studio — Soft Smoked-Glass Dark Mode, `Camera Busy` remediation, 5-tier `AI Models` rail, expanded 3-column Diagnostics drawer + Logs (`1440×900`) |
| [`references/03-sheets-plugin-giphy.png`](references/03-sheets-plugin-giphy.png) | asset | Native Sheets — 3-tab Plugin Manager (with MAS curation note) & GIPHY `GIFs \| Stickers \| Downloaded` search (`1440×900`) |
| [`references/04-sheets-models-onboarding.png`](references/04-sheets-models-onboarding.png) | asset | Native Sheets — AI Model Manager (`BEN3` + `RVM GPL-3.0` manual import), `CMIOExtension` onboarding, and Unsaved-Look Quit (`1440×900`) |
| [`references/05-macos-ecosystem.png`](references/05-macos-ecosystem.png) | asset | macOS Ecosystem — `Camera & Output` popover, Menu Bar Extra popover, M10 Clean Preview Window, and Compact `1024×768` split rail (`1440×900`) |

## Reading Order for Implementing Agents

1. [`../../AGENTS.md`](../../AGENTS.md) — workspace boundaries, `ponytail` discipline, performance budgets (`p95 ≤ 11.5 ms`), and verification gates.
2. [`../../DESIGN.md`](../../DESIGN.md) — exact colors, 2.5D shadow/sheen recipes, padding floors, and typography ladder.
3. [`ui-ux-2027-redesign.md`](ui-ux-2027-redesign.md) & `references/*.png` — visual targets, Mac App Store rules, and dynamic flows.
4. [`spec.md`](spec.md) — technical decisions TD-1 – TD-8 and frozen API contracts.
5. [`plan.md`](plan.md) — wave order, disjoint file ownership, acceptance criteria, and checkpoints.
