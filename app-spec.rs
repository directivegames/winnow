// Winnow as the updater (dg-update) and the packager (dg-dist) know
// it. Included by the app and by xtask. Installed copies look for these
// names: see "The contract with installed copies" in the dg-app-kit README
// before changing any of them.
dg_update::app_spec! {
    name: "winnow",
    env: "WINNOW",
    bundle: "winnow.app",
    inno_app_id: "{5B786918-E30D-4D08-9B58-DF10844B49CD}",
}
