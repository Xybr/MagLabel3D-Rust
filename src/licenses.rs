//! Licence texts shipped inside the app, so they travel with every copy (the Windows build is
//! a single .exe): the app's MIT License and the licences of the bundled label fonts.

pub const APP: &str = include_str!("../LICENSE");
pub const FONTS_OFL: &str = include_str!("../assets/fonts/OFL.txt");
pub const FONTS_UFL: &str = include_str!("../assets/fonts/UFL.txt");

/// Everything, for `--licenses` and the in-app Licences window.
pub fn all() -> String {
    format!(
        "MagLabel 3D\n===========\n\n{APP}\n\nLabel fonts (SIL Open Font License 1.1)\n=======================================\n\n{FONTS_OFL}\n\nLabel font Ubuntu (Ubuntu Font Licence 1.0)\n===========================================\n\n{FONTS_UFL}"
    )
}
