//! Bundled assets: Boa's own files under `crates/boa-app/assets/` (the app
//! icon `boa-icon.png`, from the Tauri app's `ui/src/assets/`; Lucide icons
//! gpui-component doesn't bundle, ISC, and the database logos, CC0, under
//! `icons/`), in front of kit's (the Geist fonts, see [`kit::assets`]) and
//! gpui-component's icon set.

use rust_embed::RustEmbed;

/// Boa's embedded files.
#[derive(RustEmbed, Debug)]
#[folder = "assets"]
#[include = "boa-icon.png"]
#[include = "icons/*.svg"]
pub struct BoaAssets;

/// The app's asset source: Boa's files, then kit's, then gpui-component's.
pub type Assets = kit::assets::Layered<BoaAssets>;

#[cfg(test)]
mod tests {
    use gpui::AssetSource as _;

    use super::*;

    #[test]
    fn every_icon_the_views_use_loads() {
        let assets = Assets::default();
        for icon in crate::views::chrome::USED_ICONS {
            let path = icon.path();
            assert!(assets.load(&path).expect("load").is_some(), "{path}");
        }
        for icon in crate::views::chrome::BoaIcon::ALL {
            let path = icon.path();
            assert!(assets.load(path).expect("load").is_some(), "{path}");
        }
        assert!(assets.load("boa-icon.png").expect("load").is_some());
    }

    #[test]
    fn layers_over_kit_and_component_assets() {
        let assets = Assets::default();
        assert!(assets.load("icons/check.svg").expect("load").is_some());
        assert!(
            assets
                .load("fonts/Geist-Regular.ttf")
                .expect("load")
                .is_some()
        );
    }
}
