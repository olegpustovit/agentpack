# pxui gaps for Agentpack Native

| Capability | Evidence and impact | Task |
|---|---|---|
| Attribute renderer memory to atlas textures, retained canvas and drawables | With pxui `6c23f07d`, the 1200 × 800 fixture window measured 64.6 MiB physical footprint after 82 forced frames, 19.6 MiB above budget. A separate live `vmmap -summary` sample measured 53.4 MiB after the first presentation, with 9.9 MiB IOAccelerator graphics and 3.7 MiB IOSurface resident. The current UI accounts for only 64 KiB of CPU atlas and 7,424 B of glyph lists. Expose texture and drawable bytes by owner so the app can identify which renderer allocations account for the difference and qualify coverage against 45 MiB. | S0.8, memory contract |
| Hud/toast placement is window lower corner; no top-right anchor | pxui `Ui::toasts` only stacks at lower end (spec) | S3.5; using toasts + separate trace label for now |
| Native text input and clipboard requests from a custom focusable view | `Ui::signal_keys` can deliver committed text and paste, but the public wrapper exposes clipboard and IME requests as getters only. Normal text fields own these requests. A terminal needs to request native input at its grid cursor and copy or paste a cell selection without installing a text editor. | S4.2, terminal Copy, Paste and native IME |
