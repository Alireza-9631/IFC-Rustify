//! ifc-core: open very large IFC files quickly, inspect them, edit them and save the result.

pub mod csg;
pub mod edit;
pub mod geometry;
pub mod model;
pub mod props;
pub mod query;
pub mod schema;
pub mod section;
pub mod step;

pub use edit::{plan, save_as, Edit, SavePlan};
pub use model::{Model, Product, Prop, PropertySet, SpatialNode, NONE};
pub use props::pending_property_sets;
pub use schema::Schema;
pub use step::Value;
