//! Rendering for the Horizon client: texture atlas, chunk mesher, camera,
//! ray casting, debug font, and the wgpu scene renderer.

pub mod adapter;
pub mod atlas;
pub mod camera;
pub mod font;
pub mod mesher;
pub mod raycast;
pub mod renderer;

pub use adapter::{AdapterReport, Selection};
pub use atlas::{Atlas, FaceKind, Tile};
pub use camera::Camera;
pub use mesher::{
    mesh_all, mesh_chunk, mesh_neighbourhood, BlockTable, MeshData, Neighbourhood, Vertex,
};
pub use raycast::RayHit;
