//! Map decode — each map object's geographic field, analytic layout type, title, and attached
//! data/category bindings.

use super::bindings::{binding_scopes, GridBindings};
use crate::build_model::row_of;
use crate::codec::RecordNode;
use crate::field_table::table::Cell;
use crate::field_table::tables as ft;
use crate::model::{ChartLayoutType, MapObject};
use crate::records::rtype::*;

/// Per-map details collected from each `0x00b6 MapObject` binding scope, keyed by map object name.
#[derive(Default)]
struct MapDetails {
    geographic_field: String,
    layout_type: ChartLayoutType,
    title: String,
}

/// Report-wide decoded map details assembled onto [`MapObject`]s during post-walk attachment.
pub(super) struct MapAttach {
    details: std::collections::HashMap<String, MapDetails>,
}

impl MapAttach {
    /// Collect all map details (`0x0119`, `0x011c`, `0x011b`) from `0x00b6 MapObject` binding scopes.
    pub(super) fn new(tree: &[RecordNode], logical: &[u8]) -> Self {
        Self {
            details: collect_map_details(tree, logical),
        }
    }

    /// Attach decoded map properties and analytic data/category bindings onto `map`.
    pub(super) fn attach(
        &mut self,
        name: &str,
        map: &mut MapObject,
        bindings: Option<&GridBindings>,
    ) {
        if let Some(d) = self.details.remove(name) {
            map.geographic_field = d.geographic_field;
            map.layout_type = d.layout_type;
            map.title = d.title;
        }
        if let Some(refs) = bindings {
            map.data_refs = refs.data.clone();
            map.category_refs = refs.category.clone();
        }
    }
}

/// Collect each map's geographic field (`0x0119`), analytic layout type (`0x011c`), and title
/// (`0x011b`) from the flat binding region, keyed by map object name.
fn collect_map_details(
    tree: &[RecordNode],
    logical: &[u8],
) -> std::collections::HashMap<String, MapDetails> {
    let mut out: std::collections::HashMap<String, MapDetails> = std::collections::HashMap::new();
    for (current, node) in binding_scopes(tree, logical, &[MAP_OBJECT]) {
        let Some(name) = &current else { continue };
        match node.rtype {
            MAP_DEFINITION => {
                let row = row_of(node, logical, &ft::MAP_DEFINITION);
                out.entry(name.clone()).or_default().geographic_field =
                    row.text("geographic_field").to_owned();
            }
            CHART_ANALYTIC => {
                let row = row_of(node, logical, &ft::CHART_ANALYTIC);
                if let Some(code) = row.get("layout_type").and_then(Cell::u) {
                    out.entry(name.clone()).or_default().layout_type =
                        ChartLayoutType::from_code(code as u8);
                }
            }
            MAP_DEFINITION_PROPERTIES => {
                let row = row_of(node, logical, &ft::MAP_DEFINITION_PROPERTIES);
                out.entry(name.clone()).or_default().title = row.text("title").to_owned();
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::model::{ChartLayoutType, ReportObjectKind};

    #[test]
    fn decodes_map_object_from_corpus_fixture() {
        let Some(path) = rpt_test_support::corpus_reports().into_iter().find(|p| {
            p.file_name()
                .is_some_and(|n| n == "USA Orders, Red, White, and Blue(map).rpt")
        }) else {
            return;
        };
        let rpt = crate::Rpt::open(&path).expect("open map fixture");
        let map_obj = rpt
            .report()
            .objects()
            .find(|o| o.name == "Map2")
            .expect("Map2 object present");
        let ReportObjectKind::Map(m) = &map_obj.kind else {
            panic!("expected ReportObjectKind::Map, got {:?}", map_obj.kind);
        };
        assert_eq!(m.geographic_field, "Customer.Region");
        assert_eq!(m.data_refs, vec!["Orders.Order Amount".to_string()]);
        assert_eq!(m.category_refs, vec!["Customer.Region".to_string()]);
        assert_eq!(m.layout_type, ChartLayoutType::Detail);
        assert_eq!(m.title, "Order Distribution for USA");
    }
}
