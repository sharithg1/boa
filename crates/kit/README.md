# kit

The GPUI building blocks Boa and Civet share, so both apps look and behave
the same. Both apps' Tauri UIs used the same design (main.css `.dark`, the
13 px type scale, Geist / Geist Mono, shadcn/ui pieces); kit is that design
as GPUI code, extracted from Boa's port.

**Rule:** kit is app-agnostic. No Postgres or terminal code, no `boa-core`
dependency, no app names in strings. An app adds its own tokens, icons and
policy on top (see how `boa-app` does it below).

## What's in it

| Module | What |
|---|---|
| `theme` | `Palette` (main.css `.dark` tokens), `text::*` type scale, `radius::*`, fonts; `init` maps them onto gpui-component's `Theme` |
| `assets` | the Geist / Geist Mono TTFs (`load_fonts`), `Layered<AppEmbed>`: an app's embedded files over kit's and gpui-component's icons |
| `chrome` | `icon`, `tooltip`, `icon_button`, `menu_row`, `status_dot`, `kbd`, `vsep`, `WindowDrag`, traffic-lights inset |
| `checkbox` | gpui-component's `Checkbox` at its Tailwind size (`WithRem`) |
| `toasts` | `Toasts` model (keyed replace, TTL, max 5, actions) and `ToastsView` |
| `panel_resize` | side-panel resize handle and drag arithmetic (`Edge`, `ResizeDrag`); the app clamps and saves |
| `platform` | macOS wake / network-change events (`watch`), the `applicationShouldTerminate:` hook (`terminate::intercept`). The only `unsafe` in kit, scoped and approved |
| `updater` (feature `updater`) | self-update from a tauri-plugin-updater style `latest.json` feed: `UpdaterConfig` (app name, User-Agent, env prefix), check / download / minisign verify / `.app` swap / relaunch, the `Updater` state machine. The app passes its feed URL, public key and version |
| `dev` (feature `dev`) | drive a window from a command file (`dev::input`); with `screenshot`, render it offscreen to a PNG (`dev::save_frame`). Never in release builds |

## Using it from an app

```rust
// At startup, before opening windows:
gpui_component::init(cx);
kit::assets::load_fonts(cx)?;
kit::theme::init(cx);          // or the app's theme::init, which calls it first

// Asset source: the app's RustEmbed type in front of kit's.
gpui_platform::application().with_assets(kit::assets::Layered::<AppAssets>::default())
```

Every window's root must be gpui-component's `Root` (dialogs, popovers and
menus need it). Read colours with `kit::theme::ActivePalette`
(`cx.palette()`), or with an app palette that derefs to kit's, as Boa's
`theme::Palette` does to add its SQL editor tokens.

## Versions

GPUI and gpui-component are pinned with `=` in the workspace `Cargo.toml`,
and kit's public API uses their types: **an app must build against exactly
the versions kit does**, or the types won't match. Bump gpui, gpui_platform
and gpui-component together, in kit first, then in each app.

## Moving it out

kit lives in Boa's workspace while its API settles, verified by Boa's tests
and screenshots. When Civet starts using it, move it to its own repository
(`git filter-repo --path crates/kit` keeps the history) and depend on it by
git rev from both apps, with a local `[patch]` in `.cargo/config.toml` (not
committed) for working on kit and an app side by side.
