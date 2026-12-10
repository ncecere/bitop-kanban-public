fn main() {
    // Download the Iconify set used by `iconify_icon!` and stage it for compilation.
    topcoat::icon::iconify::BuildConfig::new()
        .icon_set("lucide")
        .stage()
        .unwrap();
}
