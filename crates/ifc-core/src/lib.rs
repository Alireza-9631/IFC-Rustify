//! ifc-core: open very large IFC files quickly, inspect them, edit them and save the result.

pub mod assembly;
pub mod bcf;
pub mod clash;
pub mod cloud;
pub mod color;
pub mod compare;
pub mod csg;
pub mod dims;
pub mod documents;
pub mod drawing;
pub mod edit;
pub mod geometry;
pub mod gltf;
pub mod groups;
pub mod measure;
pub mod merge;
pub mod model;
pub mod position;
pub mod props;
pub mod quantity;
pub mod query;
pub mod rules;
pub mod schedule;
pub mod schema;
pub mod section;
pub mod sheet;
pub mod split;
pub mod step;
pub mod table;
pub mod templates;
pub mod xml;

pub use edit::{plan, save_as, Edit, SavePlan};
pub use model::{Model, Product, Prop, PropertySet, SpatialNode, NONE};
pub use props::{pending_property_sets, NewProp};
pub use schema::Schema;
pub use step::Value;
