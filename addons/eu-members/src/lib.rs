//! EU member states on the European Union's add-on (Ferrum docs/plan/localization.md, L2), each its
//! own app: Belgium (Peppol between businesses), Italy (FatturaPA through SDI), Poland (FA(3)
//! through KSeF) and Romania (CIUS-RO through ANAF's e-Factura), with what member states add to the EU's VAT at home ([`member`]: small
//! businesses' exemptions, the domestic reverse charge). Germany has its own crate (`ferrum-de`), on [`member`] too.
//!
//! Each module is an app as Ferrum compiles them in (`MANIFEST`, `packages`, `register`,
//! `reports`, `maintenance`): its manifest is `apps/<code>.yaml` and its package `packages/<code>`.

pub mod anaf;
mod keys;
pub mod member;

pub mod be;
pub mod es;
pub mod fr;
pub mod it;
pub mod pl;
pub mod pt;
pub mod ro;

pub(crate) use ferrum_domain::util;

include!(concat!(env!("OUT_DIR"), "/packages.rs"));

/// One member state's package.
pub(crate) fn packages_of(name: &str) -> std::result::Result<Vec<ferrum_meta::Package>, ferrum_meta::MetaError> {
    let mine: Vec<(&str, &str, &str)> = EMBEDDED.iter().filter(|(p, _, _)| *p == name).copied().collect();
    ferrum_meta::catalog::load_embedded(&mine)
}

/// A member state's app around its `rules()`, `hooks()` and `reports_list()`.
macro_rules! app {
    ($code:literal) => {
        /// The app's `app.yaml`.
        pub const MANIFEST: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/apps/", $code, ".yaml"));
        /// The app's package.
        pub const PACKAGE: &str = $code;
        /// Further manifests the server lists beside this app's (none).
        pub const EXTRA_MANIFESTS: &[(&str, &str)] = &[];

        pub fn packages() -> std::result::Result<Vec<ferrum_meta::Package>, ferrum_meta::MetaError> {
            crate::packages_of(PACKAGE)
        }

        /// Registers the member state's rules after the EU's, which they adjust, and its hooks.
        pub fn register(h: &mut ferrum_kernel::HookRegistry) {
            ferrum_app_erp::localization::add(std::sync::Arc::new(rules()));
            h.scoped(&[PACKAGE.to_string()], hooks);
        }

        pub fn reports() -> Vec<std::sync::Arc<dyn ferrum_domain::reports::ReportSource>> {
            reports_list()
        }

        pub async fn maintenance(_k: &ferrum_kernel::Kernel, _tenant: uuid::Uuid) -> ferrum_kernel::Result<()> {
            Ok(())
        }
    };
}
pub(crate) use app;

#[cfg(test)]
mod tests {
    #[test]
    fn every_package_fits_the_eu_and_erp() {
        for code in ["be", "es", "fr", "it", "pl", "pt", "ro"] {
            let mine = super::packages_of(code).unwrap_or_else(|e| panic!("{code}: {e}"));
            assert_eq!(mine.len(), 1, "{code}");
            let mut all = ferrum_domain::packages().expect("the shared packages");
            all.extend(ferrum_app_erp::packages().expect("ERP's packages"));
            all.extend(ferrum_eu::packages().expect("the EU's package"));
            all.extend(mine);
            let catalog = ferrum_meta::Catalog::from_packages(all).unwrap_or_else(|e| panic!("{code}: {e}"));
            let schema = ferrum_meta::effective::build(&catalog, &["eu".to_string(), code.to_string()], &[], 1).unwrap_or_else(|e| panic!("{code}: {e}"));
            assert!(schema.warnings.is_empty(), "{code}: {:?}", schema.warnings);
        }
        assert!(super::it::MANIFEST.contains("id: it") && super::pl::MANIFEST.contains("eu:"));
    }

    /// The charts of accounts the members ship (erp-5): each maps every role ERP and its add-ons book to (what a chart
    /// template is saved with), is deep enough to work with, and says where it was read and that no accountant has
    /// reviewed it.
    #[test]
    fn each_members_chart_maps_every_role() {
        let mut found = Vec::new();
        for code in ["be", "es", "fr", "it", "pl", "pt", "ro"] {
            for p in super::packages_of(code).unwrap_or_else(|e| panic!("{code}: {e}")) {
                for s in p.manifest.seed.iter().filter(|s| s.entity == "ChartTemplate") {
                    for r in &s.records {
                        let rows: Vec<ferrum_kernel::Doc> =
                            r["accounts"].as_array().expect("accounts").iter().map(|a| a.as_object().cloned().expect("a row")).collect();
                        let name = r["template_name"].as_str().unwrap_or_default().to_string();
                        let problems = ferrum_app_erp::setup::template_problems(&rows);
                        assert!(problems.is_empty(), "{name}: {problems:?}");
                        assert!((100..=600).contains(&rows.len()), "{name}: {} rows", rows.len());
                        let notes = r["notes"].as_str().unwrap_or_default();
                        assert!(
                            notes.contains("read on 2026-") && notes.contains("Not yet reviewed by an accountant"),
                            "{name}: its notes name no source and day"
                        );
                        assert_eq!(r["country"].as_str().map(str::to_lowercase).as_deref(), Some(code), "{name}");
                        found.push(name);
                    }
                }
            }
        }
        found.sort();
        assert_eq!(found, ["France: Plan comptable général", "Portugal: SNC", "Romania: Planul de conturi general", "Spain: Plan General de Contabilidad"]);
    }
}
