//! Geographic map objects (`0x00b6`, `0x0119`, `0x011b`, `0x012a`).

use super::*;

/// `0x00b6 MapObject` — opens a map's binding block, carrying the same structure as
/// `0x00b4 ChartObject`: a nested `0x00b3 ChartAnalyticObject` (which in turn nests `0x00ae` and
/// `0x009e` carrying the map object's name), followed by the render extent as narrowing `TwipSize`
/// (width then height).
pub(crate) const MAP_OBJECT: Table = Table {
    dialect: Dialect::Contents,
    rtype: 0x00b6,
    name: "MapObject",
    fields: &[
        Field::new("analytic_object", Kind::Child(0x00b3)),
        Field::new("width", Kind::VarU32),
        Field::new("height", Kind::VarU32),
    ],
};

/// `0x0119 MapDefinition` — names the geographic field bound to the map (as a `FieldRef`).
pub(crate) const MAP_DEFINITION: Table = Table {
    dialect: Dialect::Contents,
    rtype: 0x0119,
    name: "MapDefinition",
    fields: &[Field::new("geographic_field", Kind::FieldRef)],
};

/// `0x011b MapDefinitionProperties` — stores the map title after a 2-byte prefix, followed by 17
/// bytes of trailing map flags preserved as `Skip` until additional map samples witness them.
pub(crate) const MAP_DEFINITION_PROPERTIES: Table = Table {
    dialect: Dialect::Contents,
    rtype: 0x011b,
    name: "MapDefinitionProperties",
    fields: &[
        Field::new("_u0", Kind::U16Be),
        Field::new("title", Kind::Str),
        Field::new("_u1", Kind::Skip(17)),
    ],
};

/// `0x012a MapLayerDefinition` — 14-byte map layer configuration block preserved as `Skip` until
/// additional map samples witness individual layer fields.
pub(crate) const MAP_LAYER_DEFINITION: Table = Table {
    dialect: Dialect::Contents,
    rtype: 0x012a,
    name: "MapLayerDefinition",
    fields: &[Field::new("_u0", Kind::Skip(14))],
};
