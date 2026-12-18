//! Declarative CAD visual items and their compilation to draw batches.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use ferrocad_geom::Tessellation;
use ferrocad_graphics::{
    DepthCompare, DepthState, DrawPacket, Generation, Geometry, MeshId, PickId, RenderQueue,
    ShaderProgram, ShadowFootprint, StateSnapshot, Topology, Vertex, theme,
};
use ferrocad_types::{Matrix4, Placement, Vector3};

use crate::workplane::Workplane;

/// How a [`ShapeItem`] is drawn.
///
/// The three CAD display modes decompose into the existing [`Topology`] packets: a
/// surface is a [`Topology::Triangles`] packet and the edges a [`Topology::Lines`] one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrawMode {
    /// Shaded surfaces only.
    #[default]
    Shaded,
    /// Wireframe edges only.
    Wireframe,
    /// Shaded surfaces with their edges (the CAD default).
    ShadedWithEdges,
}

impl DrawMode {
    /// Whether this mode draws the shaded surface.
    fn has_surface(self) -> bool {
        matches!(self, DrawMode::Shaded | DrawMode::ShadedWithEdges)
    }

    /// Whether this mode draws the wireframe edges.
    fn has_edges(self) -> bool {
        matches!(self, DrawMode::Wireframe | DrawMode::ShadedWithEdges)
    }
}

/// The selection highlight wire colour (linear `#38BDF8`, the manipulators' active
/// cyan). It stays opaque so the selected topology reads crisply over the tint.
pub const HIGHLIGHT_COLOR: [f32; 4] = [0.040, 0.509, 0.939, 1.0];

/// The selection highlight face tint: the same linear `#38BDF8` at 12% alpha, so the
/// natural surface and its base edges stay visible through it.
///
/// The scene triangle pipeline is normally `BlendState::REPLACE`. The highlight surface
/// therefore uses a non-default depth state ([`HIGHLIGHT_DEPTH`]), which gives it a
/// blended pipeline variant in the wgpu renderer: alpha blends, but the depth test and
/// the bias still keep it on top of the coplanar surface it marks.
pub const HIGHLIGHT_TINT: [f32; 4] = [0.040, 0.509, 0.939, 0.12];

/// How far towards the camera the highlight is pushed in clip space, so it wins the
/// depth test against the coplanar surface it marks.
pub const HIGHLIGHT_DEPTH_BIAS: f32 = 1e-5;

/// How far towards the camera the highlight **wire** is pushed.
///
/// The base wire is emitted at [`WIRE_DEPTH_BIAS`] and writes depth, so a highlight wire
/// at the same bias loses the `Less` test against it and paints nothing. One hair more
/// puts the selected edge on top of the edge it marks (and of the tint, which keeps
/// [`HIGHLIGHT_DEPTH_BIAS`]).
pub const HIGHLIGHT_WIRE_DEPTH_BIAS: f32 = 3e-5;

/// The highlight surface's depth state: test against the scene, but write no depth.
///
/// The non-default state is deliberate. It selects the renderer's blended triangle
/// variant (so the 12% tint actually blends), and no write means the tint cannot hide
/// the base wire or the highlight wire drawn after it.
pub const HIGHLIGHT_DEPTH: DepthState = BLENDED_DEPTH;

/// A translucent overlay surface's depth state: test against the scene, write no depth.
///
/// A non-default state selects the renderer's blended triangle variant. It is used by
/// the selection tint and by gizmo ribbons/glass planes, which need alpha instead of the
/// opaque scene pipeline's `REPLACE`.
pub const BLENDED_DEPTH: DepthState = DepthState {
    test: true,
    write: false,
    compare: DepthCompare::Less,
};

/// A manipulator overlay's depth state: draw **on top of the scene**, write no depth.
///
/// A gizmo is a control, not scene geometry. When its origin sits inside or on the model
/// (the usual case for an object-origin triad), a `Less` test rejects the whole foreground
/// pass and leaves only the [`GHOST_DEPTH`] pass at `ghost_alpha` seeing through, which
/// reads as a faint watermark. `Always` keeps the handles fully legible; the analytic hit
/// test, not the depth buffer, is what keeps clicks in the empty interior passing through.
/// The non-default state also selects the renderer's blended variant, so `opacity` works.
pub const OVERLAY_DEPTH: DepthState = DepthState {
    test: true,
    write: false,
    compare: DepthCompare::Always,
};

/// How much of an overlay's ink an occluded ghost pass keeps (35%).
pub const GHOST_SURFACE_ALPHA: f32 = 0.35;

/// The ghost-edge depth state: pass only where opaque geometry occludes the edge.
///
/// A ghost pass writes no depth and alpha-blends, so the hidden portions of an edge
/// read at the occluded-edge token instead of disappearing entirely.
pub const GHOST_DEPTH: DepthState = DepthState {
    test: true,
    write: false,
    compare: DepthCompare::Greater,
};

/// How far towards the camera an edge is pushed in clip space.
///
/// A wireframe lies exactly on the surface it bounds, so without a bias it z-fights with
/// it (and loses the picking depth test to it). A hair in front makes the drawn edge
/// stable and lets an exact click on it select the edge rather than the face.
pub const WIRE_DEPTH_BIAS: f32 = 2e-5;

/// How soft an item's ground shadow is, as a fraction of its larger half-extent.
const SHADOW_BLUR_FRACTION: f32 = 0.25;
/// The smallest world-space shadow blur, so a tiny item still has a soft edge.
const SHADOW_MIN_BLUR: f32 = 1e-3;

/// A declarative, already-tessellated CAD shape.
///
/// The item draws raw buffers — vertex positions, optional per-vertex normals, triangle
/// indices and edge segment indices — plus display attributes. It carries no document
/// object and no scene-graph node: [`emit`](Self::emit) turns it into
/// [`DrawPacket`](ferrocad_graphics::DrawPacket)s.
///
/// The buffers, the mesh identities and the emitted [`Geometry`] live in a shared
/// [`ShapeGeometry`], so an item that keeps its geometry across a document sync shares
/// all three with every queue compiled from it (see [`ShapeGeometry`]). The mesh
/// identity is allocated once per geometry and is **stable** across `emit` calls, so a
/// renderer's `(mesh_id, generation)` upload cache hits; changing the geometry with
/// [`set_shape`](Self::set_shape) bumps the generation to force a re-upload.
#[derive(Clone, Debug)]
pub struct ShapeItem {
    entity_id: u32,
    placement: Placement,
    /// An optional preview transform composed after [`placement`](Self::placement)
    /// (`world = placement * temporary`). Used by interactive gizmos to preview a drag
    /// without touching the document; `None` in the resting state.
    temporary_transform: Option<Matrix4>,
    draw_mode: DrawMode,
    surface_color: [f32; 4],
    /// The side/down-facing colour for a two-tone surface (alpha `0` = off).
    shade_color: Option<[f32; 4]>,
    edge_color: [f32; 4],
    /// The ink of the occluded (depth-`Greater`) wire pass. The scene preset's
    /// `edge_occluded` token; gizmos that opt into a ghost keep the default.
    ghost_edge_color: [f32; 4],
    /// Emit a second, depth-`Greater` wire pass for the occluded edges. Off by
    /// default so gizmos, the navicube and transient tools keep their overlay look;
    /// a document entity opts in (see `ferrocad_shell_python::display`).
    ghost_edges: bool,
    /// Emit a second, depth-`Greater` surface/wire pass at [`GHOST_SURFACE_ALPHA`], so
    /// an occluded gizmo handle stays readable behind a solid.
    ghost_surface: bool,
    /// The alpha multiplier of the occluded surface/wire ghost pass, in `0.0..=1.0`.
    ghost_alpha: f32,
    /// The surface pass's depth state. The opaque default writes depth; a translucent
    /// gizmo plane or ribbon uses [`BLENDED_DEPTH`].
    surface_depth: DepthState,
    /// The wire pass's depth state. It is normally the opaque default; a control overlay
    /// uses [`OVERLAY_DEPTH`] so its rim cannot be swallowed by the body it marks.
    wire_depth: DepthState,
    edge_width: f32,
    selectable: bool,
    /// Whether the surface uses the unlit, anti-aliased ribbon fragment stage.
    ribbon_aa: bool,
    /// Whether the surface takes the view-dependent material lighting (specular,
    /// hemisphere ambient, highlight tone map). Off by default so overlay inks keep the
    /// legacy diffuse path; document and preview solids opt in.
    lit_surface: bool,
    /// The buffers, mesh ids and emitted passes this item draws. Shared, so two items can
    /// draw the same geometry without a copy (a document sync reuses the item itself for
    /// an unchanged object; see `DisplaySync`).
    geometry: Arc<ShapeGeometry>,
    /// The object's own origin in world space (the placement's base point), when the
    /// provider knows it. A gizmo hugs it and doubles as an origin indicator; absent
    /// means the caller falls back to the bounding box's base corner.
    origin: Option<[f32; 3]>,
    /// Whether to emit [`Topology::Points`] for the geometry's topological vertices.
    show_vertices: bool,
    /// The part ids to highlight (sorted and deduplicated).
    highlight: Vec<u32>,
    highlight_surface_mesh: MeshId,
    highlight_wire_mesh: MeshId,
    /// Bumped when the highlight changes, so its sub-meshes re-upload without
    /// invalidating the base mesh.
    highlight_generation: Generation,
    /// The emitted highlight passes, derived from [`highlight`](Self::highlight) and the
    /// geometry. Cached so re-emitting an unchanged selection is a pointer copy; cleared
    /// by [`set_highlight`](Self::set_highlight).
    highlight_surface: OnceLock<Option<Arc<Geometry>>>,
    highlight_wire: OnceLock<Option<Arc<Geometry>>>,
    /// An authored shader program that draws this item's packets together with their own
    /// mesh. `None` means the scene material.
    program: Option<Arc<ShaderProgram>>,
    /// The item's world AABB and ground footprint, with the transforms they were measured
    /// at.
    ///
    /// The stage AABB is a program input (an axis overlay places its labels from it) and so
    /// is the shadow footprint, so both are recomputed whenever an item moves — on every
    /// frame of a drag. Caching them against their transform keeps that O(items) instead of
    /// O(vertices): a move only changes the translation, and a translated box (or plane
    /// footprint) is the box shifted.
    ///
    /// Shared by every clone of the item. A document sync rebuilds the stage around
    /// *clones* of the items it already had, so a cell the viewport measured in the previous
    /// stage is still there when the next one asks — without it, an unchanged body was
    /// re-measured (12 ms on a 1.2 M-triangle document) on every commit.
    measured: Arc<Mutex<Measured>>,
}

/// What an item measured about itself, and the transform it measured it at.
///
/// Both entries are keyed by the matrix (and, for a footprint, the plane) they were taken
/// at, so a stale one is never used: a translation shifts the cached numbers exactly, and
/// anything else re-measures.
#[derive(Clone, Debug, Default)]
struct Measured {
    bounds: Option<(Matrix4, ([f32; 3], [f32; 3]))>,
    footprint: Option<(Matrix4, Workplane, ShadowFootprint)>,
}

/// One shape's buffers, mesh identities and emitted draw passes.
///
/// Shared behind an [`Arc`] by every [`ShapeItem`] that draws it. A document sync rebuilds
/// the stage's items on every commit, and doing that by copying each object's arrays was
/// O(vertices) in the scene, twice (once into the new item, once into each queue compiled
/// from it); a fresh [`MeshId`] per build also missed the renderer's upload cache, so the
/// GPU re-uploaded every mesh. Both follow the geometry from the synchroniser to the
/// renderer, so the id, the buffers and the emitted [`Geometry`] are shared and only an
/// object whose mesh actually changed allocates a new identity.
#[derive(Clone, Debug)]
pub struct ShapeGeometry {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    /// Per-position texture coordinates; empty means `[0, 0]` everywhere.
    ///
    /// A screen-space ribbon puts its lateral coordinate in `x` (`0` at one edge,
    /// `1` at the other) so the `fs_ribbon` stage can feather the silhouette.
    uvs: Vec<[f32; 2]>,
    triangles: Vec<u32>,
    edges: Vec<u32>,
    /// The sub-element id of each position ([`ferrocad_graphics::Vertex::part_idx`]);
    /// empty means every vertex is part `0`.
    parts: Vec<u32>,
    /// Part id → sub-element name (`Face6`), copied from [`Tessellation::parts`].
    part_names: Vec<String>,
    /// The position indices of the topological vertices.
    vertices: Vec<u32>,
    surface_mesh: MeshId,
    wire_mesh: MeshId,
    points_mesh: MeshId,
    generation: Generation,
    /// The emitted surface pass, built on the first [`emit`](ShapeItem::emit). Cached
    /// because it is a function of the buffers alone: the world matrix travels in the
    /// packet state, so a re-emit of an unchanged item is a pointer copy rather than a
    /// pass over every vertex.
    surface: OnceLock<Option<Arc<Geometry>>>,
    wire: OnceLock<Option<Arc<Geometry>>>,
    points: OnceLock<Option<Arc<Geometry>>>,
}

impl ShapeItem {
    /// A new, empty shape carrying `entity_id` (the picking identity).
    pub fn new(entity_id: u32) -> Self {
        Self {
            entity_id,
            placement: Placement::identity(),
            temporary_transform: None,
            draw_mode: DrawMode::default(),
            surface_color: theme::GLASS_SHADE,
            shade_color: None,
            edge_color: theme::EDGE_FRONT,
            ghost_edge_color: theme::EDGE_OCCLUDED,
            ghost_edges: false,
            ghost_surface: false,
            ghost_alpha: GHOST_SURFACE_ALPHA,
            surface_depth: DepthState::default(),
            wire_depth: DepthState::default(),
            edge_width: 1.0,
            selectable: true,
            ribbon_aa: false,
            lit_surface: false,
            geometry: Arc::new(ShapeGeometry::new()),
            origin: None,
            show_vertices: false,
            highlight: Vec::new(),
            highlight_surface_mesh: next_mesh_id(),
            highlight_wire_mesh: next_mesh_id(),
            highlight_generation: Generation(0),
            highlight_surface: OnceLock::new(),
            highlight_wire: OnceLock::new(),
            measured: Arc::new(Mutex::new(Measured::default())),
            program: None,
        }
    }

    /// Replace the tessellation (the counterpart of the `set_shape(...)` call a
    /// `ViewProvider` makes from an OCCT tessellation).
    ///
    /// * `positions` — `N` vertex positions.
    /// * `normals` — either `N` per-vertex normals (indices then share vertices) or
    ///   empty (the surface is flat-shaded per triangle).
    /// * `triangles` — flat triangle indices, three per triangle.
    /// * `edges` — flat edge segment indices, two per segment.
    pub fn set_shape(
        &mut self,
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        triangles: Vec<u32>,
        edges: Vec<u32>,
    ) {
        self.set_mesh(positions, normals, triangles, edges, Vec::new());
    }

    /// Replace the tessellation **and** tag each position with its sub-element id.
    ///
    /// `parts` is indexed by position, matching what a
    /// [`ferrocad_geom::Tessellation`] carries; a shorter (or empty) list leaves the
    /// remaining vertices at part `0`.
    pub fn set_mesh(
        &mut self,
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        triangles: Vec<u32>,
        edges: Vec<u32>,
        parts: Vec<u32>,
    ) {
        self.set_mesh_uv(positions, normals, Vec::new(), triangles, edges, parts);
    }

    /// Replace the tessellation with per-vertex texture coordinates.
    ///
    /// `uvs` is indexed by position; an empty list means `[0, 0]` everywhere. A ribbon
    /// needs this to carry its lateral coordinate to the anti-aliasing fragment stage.
    pub fn set_shape_uv(
        &mut self,
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        uvs: Vec<[f32; 2]>,
        triangles: Vec<u32>,
        edges: Vec<u32>,
    ) {
        self.set_mesh_uv(positions, normals, uvs, triangles, edges, Vec::new());
    }

    fn set_mesh_uv(
        &mut self,
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        uvs: Vec<[f32; 2]>,
        triangles: Vec<u32>,
        edges: Vec<u32>,
        parts: Vec<u32>,
    ) {
        self.geometry_mut()
            .set_mesh(positions, normals, uvs, triangles, edges, parts);
        // The measurements are of the old vertices, and so are the emitted highlight
        // passes.
        self.clear_measurements();
        self.highlight_generation = Generation(self.highlight_generation.0 + 1);
        self.highlight_surface = OnceLock::new();
        self.highlight_wire = OnceLock::new();
    }

    /// Forget the cached world box and footprint (the geometry changed).
    fn clear_measurements(&self) {
        let mut measured = self
            .measured
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *measured = Measured::default();
    }

    /// The geometry, ready to be rewritten.
    ///
    /// A geometry the item has to itself is rewritten in place: the renderer keys its
    /// upload on `(mesh_id, generation)`, so the generation bump replaces the old buffers
    /// instead of leaving them in the cache. A **shared** one (the same shape another item
    /// is drawing, or a synchroniser's cache holds) is replaced by a new geometry with its
    /// own mesh ids first — rewriting it would change a shape that is on screen, and
    /// copying it under the same ids would leave two live generations fighting over one
    /// cache entry.
    fn geometry_mut(&mut self) -> &mut ShapeGeometry {
        if Arc::get_mut(&mut self.geometry).is_none() {
            self.geometry = Arc::new(ShapeGeometry::new());
        }
        Arc::get_mut(&mut self.geometry).expect("the geometry has one owner after the check")
    }

    /// The builder form of [`set_mesh`](Self::set_mesh).
    pub fn with_mesh(
        mut self,
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        triangles: Vec<u32>,
        edges: Vec<u32>,
        parts: Vec<u32>,
    ) -> Self {
        self.set_mesh(positions, normals, triangles, edges, parts);
        self
    }

    /// The per-position sub-element ids.
    pub fn parts(&self) -> &[u32] {
        &self.geometry.parts
    }

    /// Replace the tessellation from a kernel's [`Tessellation`].
    ///
    /// The per-primitive part ids are flattened into per-position ids (the OCCT
    /// tessellation duplicates vertices per face and per edge, so a position belongs
    /// to exactly one part), and the part **names** are kept so a hit's `part` can be
    /// resolved to `Face6`/`Edge3` without the original mesh.
    pub fn set_tessellation(&mut self, mesh: &Tessellation) {
        let normals = if mesh.normals.len() == mesh.positions.len() {
            mesh.normals.clone()
        } else {
            Vec::new()
        };
        let parts = parts_from_tessellation(mesh);
        let geometry = self.geometry_mut();
        geometry.set_mesh(
            mesh.positions.clone(),
            normals,
            Vec::new(),
            mesh.triangles.clone(),
            mesh.edges.clone(),
            parts,
        );
        geometry.part_names = mesh.parts.clone();
        geometry.vertices = mesh.vertices.clone();
        self.clear_measurements();
    }

    /// The builder form of [`set_tessellation`](Self::set_tessellation).
    pub fn with_tessellation(mut self, mesh: &Tessellation) -> Self {
        self.set_tessellation(mesh);
        self
    }

    /// [`set_tessellation`](Self::set_tessellation), moving the arrays.
    ///
    /// The borrowing form clones every array; this one takes the mesh, which is what
    /// `DisplaySync` has once it has read the entity, label and display mode off its
    /// `StageMesh`.
    pub fn set_tessellation_owned(&mut self, mut mesh: Tessellation) {
        let normals = if mesh.normals.len() == mesh.positions.len() {
            std::mem::take(&mut mesh.normals)
        } else {
            Vec::new()
        };
        // Reads the per-primitive ids, so it must run before any of them is taken.
        let parts = parts_from_tessellation(&mesh);
        let part_names = std::mem::take(&mut mesh.parts);
        let vertices = std::mem::take(&mut mesh.vertices);
        let geometry = self.geometry_mut();
        geometry.set_mesh(
            std::mem::take(&mut mesh.positions),
            normals,
            Vec::new(),
            std::mem::take(&mut mesh.triangles),
            std::mem::take(&mut mesh.edges),
            parts,
        );
        geometry.part_names = part_names;
        geometry.vertices = vertices;
        self.clear_measurements();
    }

    /// The consuming builder form of [`set_tessellation_owned`](Self::set_tessellation_owned).
    pub fn with_tessellation_owned(mut self, mesh: Tessellation) -> Self {
        self.set_tessellation_owned(mesh);
        self
    }

    /// A new item from a kernel tessellation.
    pub fn from_tessellation(entity_id: u32, mesh: &Tessellation) -> Self {
        Self::new(entity_id).with_tessellation(mesh)
    }

    /// A new item from a kernel tessellation the caller gives up.
    pub fn from_tessellation_owned(entity_id: u32, mesh: Tessellation) -> Self {
        Self::new(entity_id).with_tessellation_owned(mesh)
    }

    /// The part id → element name table (`Face6`, `Edge3`).
    pub fn part_names(&self) -> &[String] {
        &self.geometry.part_names
    }

    /// The element name for part `id`.
    pub fn part_name(&self, id: u32) -> Option<&str> {
        self.geometry
            .part_names
            .get(id as usize)
            .map(String::as_str)
    }

    /// The position indices of the topological vertices.
    pub fn vertices(&self) -> &[u32] {
        &self.geometry.vertices
    }

    /// Emit the vertices as points (off by default).
    pub fn with_vertices(mut self, show: bool) -> Self {
        self.show_vertices = show;
        self
    }

    /// The part ids currently highlighted.
    pub fn highlight(&self) -> &[u32] {
        &self.highlight
    }

    /// Highlight the given parts (an empty iterator clears it).
    pub fn set_highlight(&mut self, parts: impl IntoIterator<Item = u32>) {
        let mut next: Vec<u32> = parts.into_iter().collect();
        next.sort_unstable();
        next.dedup();
        if next == self.highlight {
            return;
        }
        self.highlight = next;
        self.highlight_generation = Generation(self.highlight_generation.0 + 1);
        // The emitted highlight passes were built from the old part set.
        self.highlight_surface = OnceLock::new();
        self.highlight_wire = OnceLock::new();
    }

    /// The builder form of [`set_highlight`](Self::set_highlight).
    pub fn with_highlight(mut self, parts: impl IntoIterator<Item = u32>) -> Self {
        self.set_highlight(parts);
        self
    }

    /// The builder form of [`set_shape`](Self::set_shape).
    pub fn with_shape(
        mut self,
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        triangles: Vec<u32>,
        edges: Vec<u32>,
    ) -> Self {
        self.set_shape(positions, normals, triangles, edges);
        self
    }

    /// Set the display mode (`Shaded` / `Wireframe` / `ShadedWithEdges`).
    pub fn with_draw_mode(mut self, mode: DrawMode) -> Self {
        self.draw_mode = mode;
        self
    }

    /// Set the display mode in place.
    ///
    /// The setters from here to [`set_wire_depth`](Self::set_wire_depth) overwrite every
    /// display field a document row controls. A synchroniser that keeps an item across a
    /// sync (because its geometry did not change) rewrites the whole group, so a row that
    /// switches representation — a solid becoming a glass datum card — cannot inherit a
    /// flag from the item it reused.
    pub fn set_draw_mode(&mut self, mode: DrawMode) {
        self.draw_mode = mode;
    }

    /// Set the surface colour.
    pub fn with_surface_color(mut self, color: [f32; 4]) -> Self {
        self.surface_color = color;
        self
    }

    /// Set the surface colour in place (a state change; no re-upload).
    pub fn set_surface_color(&mut self, color: [f32; 4]) {
        self.surface_color = color;
    }

    /// Set the edge colour.
    pub fn with_edge_color(mut self, color: [f32; 4]) -> Self {
        self.edge_color = color;
        self
    }

    /// Set the edge colour in place (a state change; no re-upload).
    pub fn set_edge_color(&mut self, color: [f32; 4]) {
        self.edge_color = color;
    }

    /// Set the side/down-facing colour for a two-tone surface.
    ///
    /// The surface colour is the up-facing (glass-top) ink; this is the shade. A
    /// document entity opts in through `ferrocad_shell_python::display`.
    pub fn with_shade_color(mut self, color: [f32; 4]) -> Self {
        self.shade_color = Some(color);
        self
    }

    /// Set or clear the side/down-facing colour in place.
    pub fn set_shade_color(&mut self, color: Option<[f32; 4]>) {
        self.shade_color = color;
    }

    /// Emit the occluded-edge ghost pass. Document entities opt in; overlays do not.
    pub fn with_ghost_edges(mut self) -> Self {
        self.ghost_edges = true;
        self
    }

    /// Set whether the occluded-edge ghost pass is emitted.
    pub fn set_ghost_edges(&mut self, emit: bool) {
        self.ghost_edges = emit;
    }

    /// Set the occluded wire's ink (the scene preset's `edge_occluded` token).
    pub fn set_ghost_edge_color(&mut self, color: [f32; 4]) {
        self.ghost_edge_color = color;
    }

    /// The occluded wire's ink.
    pub fn ghost_edge_color(&self) -> [f32; 4] {
        self.ghost_edge_color
    }

    /// Emit the occluded surface/wire ghost pass at [`GHOST_SURFACE_ALPHA`].
    ///
    /// A gizmo opts in: its ribbons and glass planes draw through a solid at reduced
    /// luminance instead of disappearing. The normal pass still wins where the handle is
    /// in front, because the ghost pass compares `Greater`.
    pub fn with_ghost_surface(mut self) -> Self {
        self.ghost_surface = true;
        self
    }

    /// Set whether the occluded surface/wire ghost pass is emitted.
    pub fn set_ghost_surface(&mut self, emit: bool) {
        self.ghost_surface = emit;
    }

    /// Set the alpha of the occluded surface/wire ghost pass (clamped to `0.0..=1.0`).
    ///
    /// The ghost wire pass keeps its existing factor relative to the surface: its alpha
    /// is scaled by the same `alpha` the surface uses.
    pub fn with_ghost_alpha(mut self, alpha: f32) -> Self {
        self.set_ghost_alpha(alpha);
        self
    }

    /// Set the alpha of the occluded surface/wire ghost pass (clamped to `0.0..=1.0`).
    pub fn set_ghost_alpha(&mut self, alpha: f32) {
        self.ghost_alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// The alpha multiplier of the occluded surface/wire ghost pass.
    pub fn ghost_alpha(&self) -> f32 {
        self.ghost_alpha
    }

    /// Whether the occluded surface/wire ghost pass is emitted.
    pub fn ghost_surface(&self) -> bool {
        self.ghost_surface
    }

    /// Use the unlit, anti-aliased ribbon fragment stage for this item's surface.
    pub fn with_ribbon_aa(mut self) -> Self {
        self.ribbon_aa = true;
        self
    }

    /// Whether the surface uses the unlit, anti-aliased ribbon fragment stage.
    pub fn ribbon_aa(&self) -> bool {
        self.ribbon_aa
    }

    /// Opt the surface into the view-dependent material lighting (specular, hemisphere
    /// ambient, highlight tone map). Wires, points and highlight passes stay legacy.
    pub fn with_lit_surface(mut self) -> Self {
        self.lit_surface = true;
        self
    }

    /// Set whether the surface takes the view-dependent material lighting.
    pub fn set_lit_surface(&mut self, lit_surface: bool) {
        self.lit_surface = lit_surface;
    }

    /// Whether the surface takes the view-dependent material lighting.
    pub fn lit_surface(&self) -> bool {
        self.lit_surface
    }

    /// Make the surface pass translucent (test on, write off, [`BLENDED_DEPTH`]).
    pub fn with_blended_surface(mut self) -> Self {
        self.surface_depth = BLENDED_DEPTH;
        self
    }

    /// Set the surface pass's depth state explicitly.
    pub fn with_surface_depth(mut self, depth: DepthState) -> Self {
        self.surface_depth = depth;
        self
    }

    /// Set the surface pass's depth state in place.
    pub fn set_surface_depth(&mut self, depth: DepthState) {
        self.surface_depth = depth;
    }

    /// Set the wire pass's depth state explicitly.
    pub fn with_wire_depth(mut self, depth: DepthState) -> Self {
        self.wire_depth = depth;
        self
    }

    /// Set the wire pass's depth state in place.
    pub fn set_wire_depth(&mut self, depth: DepthState) {
        self.wire_depth = depth;
    }

    /// Whether the occluded-edge ghost pass is emitted.
    pub fn ghost_edges(&self) -> bool {
        self.ghost_edges
    }

    /// Set the edge width. Stored for fidelity; the core wgpu line pipelines draw
    /// one-pixel lines, so this is not consumed yet.
    pub fn with_edge_width(mut self, width: f32) -> Self {
        self.edge_width = width;
        self
    }

    /// Set whether the shape participates in picking.
    pub fn with_selectable(mut self, selectable: bool) -> Self {
        self.selectable = selectable;
        self
    }

    /// Set the item's placement (its world transform).
    pub fn with_placement(mut self, placement: Placement) -> Self {
        self.placement = placement;
        self
    }

    /// Set the item's placement in place, for a caller that keeps the item (and so its
    /// [`MeshId`]s) rather than rebuilding it. No re-upload: the world matrix goes into
    /// the packet state at emit time.
    pub fn set_placement(&mut self, placement: Placement) {
        self.placement = placement;
    }

    /// The temporary preview transform (see [`temporary_transform`](Self::temporary_transform)).
    pub fn with_temporary_transform(mut self, transform: Option<Matrix4>) -> Self {
        self.temporary_transform = transform;
        self
    }

    /// Set or clear the temporary preview transform composed after the placement. A
    /// gizmo uses this for a live drag preview; it does not change the mesh, so no
    /// re-upload is triggered.
    pub fn set_temporary_transform(&mut self, transform: Option<Matrix4>) {
        self.temporary_transform = transform;
    }

    /// Attach an authored shader program that shades this item's packets.
    ///
    /// A program packet is never picked: the item's geometry, picking identity and
    /// generation are unchanged, only the material is replaced.
    pub fn with_program(mut self, program: Arc<ShaderProgram>) -> Self {
        self.program = Some(program);
        self
    }

    /// Set or clear the authored shader program (a state change; no re-upload).
    pub fn set_program(&mut self, program: Option<Arc<ShaderProgram>>) {
        self.program = program;
    }

    /// The authored shader program, if any.
    pub fn program(&self) -> Option<&Arc<ShaderProgram>> {
        self.program.as_ref()
    }

    /// The picking identity.
    pub fn entity_id(&self) -> u32 {
        self.entity_id
    }

    /// The item's placement.
    pub fn placement(&self) -> Placement {
        self.placement
    }

    /// The world transform the item draws with: the placement, with a temporary preview
    /// composed after it.
    ///
    /// The picker and a host that resolves a sub-element both need the same matrix the
    /// render queue receives, so this is the one place it is composed.
    pub fn world_matrix(&self) -> Matrix4 {
        let mut world = self.placement.to_matrix();
        if let Some(temporary) = &self.temporary_transform {
            world = world.mul(temporary);
        }
        world
    }

    /// The temporary preview transform, if any.
    pub fn temporary_transform(&self) -> Option<Matrix4> {
        self.temporary_transform
    }

    /// The item's world AABB `(min, max)`, cached against the transform it was measured
    /// at, or `None` when it has no positions.
    ///
    /// Measured once per transform. A **translation** — which is what every frame of a
    /// move is — shifts the cached box exactly instead of walking the vertices again; any
    /// other change (a rotation, a scale) re-measures them, so a rotated item's box stays
    /// its true world box rather than the turned corners of its old one.
    pub fn world_bounds(&mut self) -> Option<([f32; 3], [f32; 3])> {
        let world = self.world_matrix();
        let mut measured = self
            .measured
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some((at, box_)) = measured.bounds {
            if at == world {
                return Some(box_);
            }
            if let Some(shift) = translation_between(&at, &world) {
                let shifted = (
                    [
                        box_.0[0] + shift[0],
                        box_.0[1] + shift[1],
                        box_.0[2] + shift[2],
                    ],
                    [
                        box_.1[0] + shift[0],
                        box_.1[1] + shift[1],
                        box_.1[2] + shift[2],
                    ],
                );
                measured.bounds = Some((world, shifted));
                return Some(shifted);
            }
        }
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for [x, y, z] in &self.geometry.positions {
            let point = world.transform(&Vector3::new(
                f64::from(*x),
                f64::from(*y),
                f64::from(*z),
            ));
            let values = [point.x as f32, point.y as f32, point.z as f32];
            for (axis, value) in values.iter().enumerate() {
                if value.is_finite() {
                    min[axis] = min[axis].min(*value);
                    max[axis] = max[axis].max(*value);
                }
            }
        }
        if !(min[0].is_finite() && max[0].is_finite()) {
            measured.bounds = None;
            return None;
        }
        measured.bounds = Some((world, (min, max)));
        Some((min, max))
    }

    /// The item's ground footprint in `plane`'s `(u, v)` frame, measured from its placed
    /// vertices and cached against the transform and plane it was measured for.
    ///
    /// The shader projects a footprint with the plane's `(u, v)`, so the same world
    /// `(x, y)` box would land in the wrong place on a vertical workplane: the extent has
    /// to be the plane's own. That makes it a walk over every vertex, which is why it is
    /// cached exactly like [`world_bounds`](Self::world_bounds) — a move shifts it, and
    /// only a rotation, a scale, a geometry rewrite or a different plane re-measures.
    pub fn shadow_footprint(&mut self, plane: &Workplane) -> Option<ShadowFootprint> {
        if self.geometry.positions.is_empty() {
            return None;
        }
        let world = self.world_matrix();
        let mut measured = self
            .measured
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some((at, at_plane, footprint)) = &measured.footprint {
            if *at_plane == *plane {
                if *at == world {
                    return Some(*footprint);
                }
                if let Some(shift) = translation_between(at, &world) {
                    let shift = Vector3::new(
                        f64::from(shift[0]),
                        f64::from(shift[1]),
                        f64::from(shift[2]),
                    );
                    let shifted = ShadowFootprint {
                        center: [
                            footprint.center[0] + shift.dot(&plane.u) as f32,
                            footprint.center[1] + shift.dot(&plane.v) as f32,
                        ],
                        ..*footprint
                    };
                    measured.footprint = Some((world, plane.clone(), shifted));
                    return Some(shifted);
                }
            }
        }
        let mut min = [f64::INFINITY; 2];
        let mut max = [f64::NEG_INFINITY; 2];
        for position in &self.geometry.positions {
            let point = world.transform(&Vector3::new(
                f64::from(position[0]),
                f64::from(position[1]),
                f64::from(position[2]),
            ));
            let relative = point.sub(&plane.origin);
            let u = relative.dot(&plane.u);
            let v = relative.dot(&plane.v);
            min[0] = min[0].min(u);
            min[1] = min[1].min(v);
            max[0] = max[0].max(u);
            max[1] = max[1].max(v);
        }
        let half = [
            ((max[0] - min[0]) * 0.5) as f32,
            ((max[1] - min[1]) * 0.5) as f32,
        ];
        let blur = (SHADOW_BLUR_FRACTION * half[0].max(half[1])).max(SHADOW_MIN_BLUR);
        let footprint = ShadowFootprint::from_bounds(
            [min[0] as f32, min[1] as f32],
            [max[0] as f32, max[1] as f32],
            blur,
        );
        measured.footprint = Some((world, plane.clone(), footprint));
        Some(footprint)
    }

    /// The display mode.
    pub fn draw_mode(&self) -> DrawMode {
        self.draw_mode
    }

    /// The surface colour.
    pub fn surface_color(&self) -> [f32; 4] {
        self.surface_color
    }

    /// The shade (side/down-facing) ink, when the item is two-tone.
    pub fn shade_color(&self) -> Option<[f32; 4]> {
        self.shade_color
    }

    /// The surface pass's depth state.
    pub fn surface_depth(&self) -> DepthState {
        self.surface_depth
    }

    /// The wire pass's depth state.
    pub fn wire_depth(&self) -> DepthState {
        self.wire_depth
    }

    /// The edge colour.
    pub fn edge_color(&self) -> [f32; 4] {
        self.edge_color
    }

    /// The edge width (stored, not yet consumed).
    pub fn edge_width(&self) -> f32 {
        self.edge_width
    }

    /// Whether the shape is pickable.
    pub fn selectable(&self) -> bool {
        self.selectable
    }

    /// The current geometry generation.
    pub fn generation(&self) -> Generation {
        self.geometry.generation
    }

    /// Whether `other` draws the same packets as this item, apart from where it is.
    ///
    /// A commit that only moves an item leaves everything [`emit`](Self::emit) reads
    /// unchanged, so a viewport can keep the packets it already has and patch their
    /// world matrices ([`Stage::same_rigid_items`](crate::Stage::same_rigid_items)).
    ///
    /// Two groups are deliberately left out. The placement, the preview transform and the
    /// origin are the difference this ignores — the last is the placement's base point in
    /// world space, so it moves with the item — and a caller that patches adopts them.
    /// The geometry is compared by **identity** ([`Arc::ptr_eq`]): a [`ShapeGeometry`]
    /// carries its mesh ids, so the two items drawing one are the same upload in the
    /// renderer, and a synchroniser that leaves an object alone hands the next stage the
    /// geometry it already emitted. Comparing the arrays instead would be a pass over
    /// every vertex on every commit, which is the cost this fast path exists to avoid.
    pub fn same_rigid_shape(&self, other: &Self) -> bool {
        // Destructured without `..` on purpose: a field added to `ShapeItem` must be
        // classified here, or this comparison would silently stop covering it and a
        // change it cannot patch would be patched.
        let Self {
            entity_id,
            placement: _,
            temporary_transform: _,
            draw_mode,
            surface_color,
            shade_color,
            edge_color,
            ghost_edge_color,
            ghost_edges,
            ghost_surface,
            ghost_alpha,
            surface_depth,
            wire_depth,
            edge_width,
            selectable,
            ribbon_aa,
            lit_surface,
            geometry,
            origin: _,
            show_vertices,
            highlight,
            highlight_surface_mesh: _,
            highlight_wire_mesh: _,
            highlight_generation: _,
            // The emitted highlight passes derive from `highlight` and `geometry`, which
            // are compared here.
            highlight_surface: _,
            highlight_wire: _,
            // A cache derived from the positions and the transform, which are compared
            // here: two items equal on those have equal boxes (and footprints) whatever
            // each cached.
            measured: _,
            program,
        } = self;
        *entity_id == other.entity_id
            && *draw_mode == other.draw_mode
            && *surface_color == other.surface_color
            && *shade_color == other.shade_color
            && *edge_color == other.edge_color
            && *ghost_edge_color == other.ghost_edge_color
            && *ghost_edges == other.ghost_edges
            && *ghost_surface == other.ghost_surface
            && *ghost_alpha == other.ghost_alpha
            && *surface_depth == other.surface_depth
            && *wire_depth == other.wire_depth
            && *edge_width == other.edge_width
            && *selectable == other.selectable
            && *ribbon_aa == other.ribbon_aa
            && *lit_surface == other.lit_surface
            && Arc::ptr_eq(geometry, &other.geometry)
            && *show_vertices == other.show_vertices
            && *highlight == other.highlight
            && match (program, &other.program) {
                (None, None) => true,
                (Some(ours), Some(theirs)) => Arc::ptr_eq(ours, theirs),
                _ => false,
            }
    }

    /// The vertex positions.
    pub fn positions(&self) -> &[[f32; 3]] {
        &self.geometry.positions
    }

    /// The object's own origin in world space, when the display provider supplied it.
    pub fn origin(&self) -> Option<[f32; 3]> {
        self.origin
    }

    /// The datum a transform gizmo hugs.
    ///
    /// The provider's declared origin wins — it is the object's real placement point, so
    /// a triad there reads as "this is the origin" and doubles as an origin indicator —
    /// and a rotate gizmo pivots about it. A mesh that does not report one falls back to
    /// the world-aligned minimum of its bounding box, a predictable datum that never
    /// floats inside the solid.
    pub fn anchor(&self) -> Option<Vector3> {
        if let Some([x, y, z]) = self.origin {
            return Some(Vector3::new(f64::from(x), f64::from(y), f64::from(z)));
        }
        // The positions live in the frame the geometry was built in, and `placement` is how
        // they reach world space (a host that keeps the tessellation frame sets it; a row
        // whose positions are already world space leaves it identity). The preview
        // transform is deliberately not applied: a drag moves the triad explicitly, and
        // including it here would move the anchor twice.
        let world = self.placement.to_matrix();
        self.geometry.positions.iter().fold(None, |acc, [x, y, z]| {
            let point = world.transform(&Vector3::new(
                f64::from(*x),
                f64::from(*y),
                f64::from(*z),
            ));
            Some(match acc {
                None => point,
                Some(min) => {
                    Vector3::new(min.x.min(point.x), min.y.min(point.y), min.z.min(point.z))
                }
            })
        })
    }

    /// Declare the object's own origin (the placement's base point).
    pub fn with_origin(mut self, origin: Option<[f32; 3]>) -> Self {
        self.origin = origin;
        self
    }

    /// Set the object's origin in place, for a caller that keeps the item across a sync
    /// (see [`set_placement`](Self::set_placement)). The origin is the placement's base
    /// point, so it moves with the item rather than describing its geometry.
    pub fn set_origin(&mut self, origin: Option<[f32; 3]>) {
        self.origin = origin;
    }

    /// The per-vertex normals (empty when the surface is flat-shaded per triangle).
    pub fn normals(&self) -> &[[f32; 3]] {
        &self.geometry.normals
    }

    /// The flat triangle indices, three per triangle.
    pub fn triangles(&self) -> &[u32] {
        &self.geometry.triangles
    }

    /// The flat edge segment indices, two per segment.
    pub fn edges(&self) -> &[u32] {
        &self.geometry.edges
    }

    /// The model-space polyline of the topological edge named `name`, if the item
    /// carries one.
    ///
    /// Wire segments are tagged with the part id of the edge they belong to (a kernel
    /// tessellation emits one contiguous run per edge), so this collects that run and
    /// chains it end to end. It is what an edge manipulator (the F1 dress-up arc) anchors
    /// on: a click reports `Edge3`, and this resolves it to points. A run that cannot be
    /// chained is returned in emission order rather than dropped.
    pub fn edge_polyline(&self, name: &str) -> Option<Vec<[f32; 3]>> {
        self.geometry.edge_polyline(name)
    }

    /// Emit the item's draw packets into `queue`.
    ///
    /// Order: surface, wire, points, then the selection highlight: a subtle tint, then
    /// the opaque highlight wire. Both highlight passes carry [`HIGHLIGHT_DEPTH_BIAS`],
    /// so they win the depth test against the coplanar base geometry they mark.
    pub fn emit(&self, queue: &mut RenderQueue) {
        // The world transform: the placement, with the temporary preview composed after it.
        let world = self.world_matrix();
        if self.draw_mode.has_surface() {
            if let Some(geometry) = self.geometry.surface_pass() {
                let mut packet = self.packet_with_depth(
                    self.geometry.surface_mesh,
                    Topology::Triangles,
                    Arc::clone(geometry),
                    world,
                    self.surface_color,
                    0.0,
                    self.geometry.generation,
                    self.surface_depth,
                    true,
                );
                packet.state.lit_surface = self.lit_surface;
                queue.packets.push(packet);
                if self.ghost_surface {
                    // Pass only where opaque geometry already wrote a nearer depth: the
                    // hidden portion of a handle shows at 35 % instead of vanishing.
                    let mut packet = self.packet_with_depth(
                        self.geometry.surface_mesh,
                        Topology::Triangles,
                        Arc::clone(geometry),
                        world,
                        ghosted(self.surface_color, self.ghost_alpha),
                        0.0,
                        self.geometry.generation,
                        GHOST_DEPTH,
                        false,
                    );
                    packet.state.lit_surface = self.lit_surface;
                    queue.packets.push(packet);
                }
            }
        }
        if self.draw_mode.has_edges() {
            if let Some(geometry) = self.geometry.wire_pass() {
                queue.packets.push(self.packet_with_depth(
                    self.geometry.wire_mesh,
                    Topology::Lines,
                    Arc::clone(geometry),
                    world,
                    self.edge_color,
                    WIRE_DEPTH_BIAS,
                    self.geometry.generation,
                    self.wire_depth,
                    true,
                ));
                if self.ghost_edges {
                    // Pass only where the solid already wrote a nearer depth: the
                    // hidden portions of the wire show at the ghost token.
                    queue.packets.push(self.packet_with_depth(
                        self.geometry.wire_mesh,
                        Topology::Lines,
                        Arc::clone(geometry),
                        world,
                        self.ghost_edge_color,
                        WIRE_DEPTH_BIAS,
                        self.geometry.generation,
                        GHOST_DEPTH,
                        false,
                    ));
                }
                if self.ghost_surface {
                    queue.packets.push(self.packet_with_depth(
                        self.geometry.wire_mesh,
                        Topology::Lines,
                        Arc::clone(geometry),
                        world,
                        ghosted(self.edge_color, self.ghost_alpha),
                        WIRE_DEPTH_BIAS,
                        self.geometry.generation,
                        GHOST_DEPTH,
                        false,
                    ));
                }
            }
        }
        if self.show_vertices {
            if let Some(geometry) = self.geometry.points_pass() {
                queue.packets.push(self.packet(
                    self.geometry.points_mesh,
                    Topology::Points,
                    Arc::clone(geometry),
                    world,
                    self.edge_color,
                    0.0,
                    self.geometry.generation,
                ));
            }
        }

        if self.highlight.is_empty() {
            return;
        }
        if self.draw_mode.has_surface() {
            if let Some(geometry) = self.highlight_surface_pass() {
                let mut packet = self.packet_with_depth(
                    self.highlight_surface_mesh,
                    Topology::Triangles,
                    geometry,
                    world,
                    HIGHLIGHT_TINT,
                    HIGHLIGHT_DEPTH_BIAS,
                    self.highlight_generation,
                    HIGHLIGHT_DEPTH,
                    true,
                );
                // Single-colour tint: the item's `shade` would select the untinted
                // glass-shade token for side/down facets. The base surface below still
                // carries the real two-tone material.
                packet.state.shade = [0.0; 4];
                queue.packets.push(packet);
            }
        }
        // The highlight wire is a selection affordance, not part of the display style: a
        // selected edge stays visible even when the item draws no base wire (`Shaded`).
        if let Some(geometry) = self.highlight_wire_pass() {
            queue.packets.push(self.packet(
                self.highlight_wire_mesh,
                Topology::Lines,
                geometry,
                world,
                HIGHLIGHT_COLOR,
                HIGHLIGHT_WIRE_DEPTH_BIAS,
                self.highlight_generation,
            ));
        }
    }

    /// The picking id: the entity id when selectable, else the default (0).
    fn pick_id(&self) -> PickId {
        if self.selectable {
            PickId(self.entity_id)
        } else {
            PickId::default()
        }
    }

    fn packet(
        &self,
        mesh_id: MeshId,
        topology: Topology,
        geometry: Arc<Geometry>,
        world_transform: ferrocad_types::Matrix4,
        color: [f32; 4],
        depth_bias: f32,
        generation: Generation,
    ) -> DrawPacket {
        self.packet_with_depth(
            mesh_id,
            topology,
            geometry,
            world_transform,
            color,
            depth_bias,
            generation,
            DepthState::default(),
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn packet_with_depth(
        &self,
        mesh_id: MeshId,
        topology: Topology,
        geometry: Arc<Geometry>,
        world_transform: ferrocad_types::Matrix4,
        color: [f32; 4],
        depth_bias: f32,
        generation: Generation,
        depth: DepthState,
        pickable: bool,
    ) -> DrawPacket {
        DrawPacket {
            mesh_id,
            generation,
            topology,
            geometry: Some(geometry),
            state: StateSnapshot {
                world_transform,
                color,
                shade: self.shade_color.unwrap_or([0.0; 4]),
                depth_bias,
                texture: None,
                id: self.pick_id(),
                depth,
                pickable,
                ribbon: self.ribbon_aa,
                sprite: false,
                lit_surface: false,
                program: self.program.clone(),
            },
        }
    }

    /// Whether `part` is selected (`highlight` is sorted and deduplicated).
    fn is_highlighted(&self, part: u32) -> bool {
        self.highlight.binary_search(&part).is_ok()
    }

    /// The highlighted triangles, flat-shaded so each carries its part id.
    ///
    /// Derived from the geometry plus [`highlight`](Self::highlight), so it is cached
    /// here rather than in the [`ShapeGeometry`] that the rest of the passes share.
    fn highlight_surface_pass(&self) -> Option<Arc<Geometry>> {
        self.highlight_surface
            .get_or_init(|| {
                let mut selected = Vec::new();
                for triangle in self.geometry.triangles.chunks_exact(3) {
                    if self.is_highlighted(self.geometry.part_at(triangle[0])) {
                        selected.extend_from_slice(triangle);
                    }
                }
                if selected.is_empty() {
                    return None;
                }
                Some(Arc::new(flat_surface(
                    &self.geometry.positions,
                    &self.geometry.uvs,
                    &selected,
                    &self.geometry.parts,
                )))
            })
            .clone()
    }

    /// The highlighted edge segments.
    fn highlight_wire_pass(&self) -> Option<Arc<Geometry>> {
        self.highlight_wire
            .get_or_init(|| {
                let mut selected = Vec::new();
                for segment in self.geometry.edges.chunks_exact(2) {
                    if self.is_highlighted(self.geometry.part_at(segment[0])) {
                        selected.extend_from_slice(segment);
                    }
                }
                if selected.is_empty() {
                    return None;
                }
                self.geometry.wire_geometry_for(&selected).map(Arc::new)
            })
            .clone()
    }
}

impl ShapeGeometry {
    /// The shaded surface: indexed when per-vertex normals are supplied, flat-shaded
    /// (one unrolled triangle) otherwise. Built once and shared from then on.
    fn surface_pass(&self) -> Option<&Arc<Geometry>> {
        self.surface
            .get_or_init(|| {
                if self.triangles.len() < 3 {
                    return None;
                }
                if !self.normals.is_empty() && self.normals.len() == self.positions.len() {
                    let vertices = self
                        .positions
                        .iter()
                        .enumerate()
                        .zip(&self.normals)
                        .map(|((index, position), normal)| Vertex {
                            position: *position,
                            normal: *normal,
                            uv: self.uvs.get(index).copied().unwrap_or([0.0, 0.0]),
                            part_idx: self.parts.get(index).copied().unwrap_or(0),
                            color: [1.0, 1.0, 1.0, 1.0],
                        })
                        .collect();
                    Some(Arc::new(Geometry {
                        vertices,
                        indices: self.triangles.clone(),
                    }))
                } else {
                    Some(Arc::new(flat_surface(
                        &self.positions,
                        &self.uvs,
                        &self.triangles,
                        &self.parts,
                    )))
                }
            })
            .as_ref()
    }

    /// The wireframe: the position buffer indexed by the edge segments. Built once and
    /// shared from then on.
    fn wire_pass(&self) -> Option<&Arc<Geometry>> {
        self.wire
            .get_or_init(|| self.wire_geometry_for(&self.edges).map(Arc::new))
            .as_ref()
    }

    /// The wireframe for a subset of segment indices.
    ///
    /// Only the positions the indices name are emitted, re-indexed onto the run: a
    /// highlight selects one edge of a body that may have a million vertices, and
    /// carrying the whole buffer would make each selection a full pass over them.
    fn wire_geometry_for(&self, indices: &[u32]) -> Option<Geometry> {
        if indices.len() < 2 {
            return None;
        }
        let mut vertices: Vec<Vertex> = Vec::new();
        let mut remapped = Vec::with_capacity(indices.len());
        // Positions are referenced repeatedly (a shared corner belongs to several
        // segments), so the index of the emitted vertex is remembered per position.
        let mut emitted: HashMap<u32, u32> = HashMap::new();
        for &index in indices {
            let Some(position) = self.positions.get(index as usize) else {
                continue;
            };
            let emitted_index = *emitted.entry(index).or_insert_with(|| {
                let emitted_index = vertices.len() as u32;
                vertices.push(Vertex {
                    position: *position,
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 0.0],
                    part_idx: self.parts.get(index as usize).copied().unwrap_or(0),
                    color: [1.0, 1.0, 1.0, 1.0],
                });
                emitted_index
            });
            remapped.push(emitted_index);
        }
        if remapped.len() < 2 {
            return None;
        }
        Some(Geometry {
            vertices,
            indices: remapped,
        })
    }

    /// The topological vertices, as a point list. Built once and shared from then on.
    fn points_pass(&self) -> Option<&Arc<Geometry>> {
        self.points
            .get_or_init(|| {
                let mut vertices = Vec::with_capacity(self.vertices.len());
                let mut indices = Vec::with_capacity(self.vertices.len());
                for &position_index in &self.vertices {
                    let Some(position) = self.positions.get(position_index as usize) else {
                        continue;
                    };
                    indices.push(vertices.len() as u32);
                    vertices.push(Vertex {
                        position: *position,
                        normal: [0.0, 0.0, 1.0],
                        uv: [0.0, 0.0],
                        part_idx: self
                            .parts
                            .get(position_index as usize)
                            .copied()
                            .unwrap_or(0),
                        color: [1.0, 1.0, 1.0, 1.0],
                    });
                }
                (!vertices.is_empty()).then(|| Arc::new(Geometry { vertices, indices }))
            })
            .as_ref()
    }

    /// The part id at a position (the triangles and segments that use it agree).
    fn part_at(&self, position: u32) -> u32 {
        self.parts.get(position as usize).copied().unwrap_or(0)
    }

    /// The model-space polyline of the topological edge named `name`, if the geometry
    /// carries one (see [`ShapeItem::edge_polyline`]).
    fn edge_polyline(&self, name: &str) -> Option<Vec<[f32; 3]>> {
        let part = self
            .part_names
            .iter()
            .position(|candidate| candidate == name)? as u32;
        let mut segments = Vec::new();
        for pair in self.edges.chunks_exact(2) {
            let (a, b) = (pair[0] as usize, pair[1] as usize);
            if self.part_at(pair[0]) != part && self.part_at(pair[1]) != part {
                continue;
            }
            let (Some(from), Some(to)) = (self.positions.get(a), self.positions.get(b)) else {
                continue;
            };
            segments.push((*from, *to));
        }
        let (first, second) = segments.first().copied()?;
        let mut points = vec![first, second];
        for (from, to) in segments.iter().skip(1) {
            let last = *points.last().expect("a seeded polyline");
            if *from == last {
                points.push(*to);
            } else if *to == last {
                points.push(*from);
            } else {
                points.push(*from);
                points.push(*to);
            }
        }
        Some(points)
    }
}

impl ShapeGeometry {
    /// An empty geometry, with its own mesh identities.
    pub fn new() -> Self {
        Self {
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            triangles: Vec::new(),
            edges: Vec::new(),
            parts: Vec::new(),
            part_names: Vec::new(),
            vertices: Vec::new(),
            surface_mesh: next_mesh_id(),
            wire_mesh: next_mesh_id(),
            points_mesh: next_mesh_id(),
            generation: Generation(0),
            surface: OnceLock::new(),
            wire: OnceLock::new(),
            points: OnceLock::new(),
        }
    }

    /// Replace the buffers.
    ///
    /// The mesh identities stay: a renderer keys its upload on `(mesh_id, generation)`, so
    /// bumping the generation evicts the stale upload for the same id instead of leaking a
    /// new one into the cache on every edit.
    fn set_mesh(
        &mut self,
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        uvs: Vec<[f32; 2]>,
        triangles: Vec<u32>,
        edges: Vec<u32>,
        parts: Vec<u32>,
    ) {
        self.positions = positions;
        self.normals = normals;
        self.uvs = uvs;
        self.triangles = triangles;
        self.edges = edges;
        self.parts = parts;
        self.part_names.clear();
        self.vertices.clear();
        // Any geometry change invalidates a renderer's cached upload for this mesh, and
        // the emitted passes built from the old buffers.
        self.generation = Generation(self.generation.0 + 1);
        self.surface = OnceLock::new();
        self.wire = OnceLock::new();
        self.points = OnceLock::new();
    }
}

impl Default for ShapeGeometry {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-position part ids derived from a tessellation's per-primitive ids.
///
/// The OCCT tessellation duplicates vertices per face (and per edge), so a position
/// belongs to exactly one part. If a producer shares a position across parts, the
/// later primitive wins; that is why the seam documents per-face duplication.
fn parts_from_tessellation(mesh: &Tessellation) -> Vec<u32> {
    let mut parts = vec![0; mesh.positions.len()];
    for (index, triangle) in mesh.triangles.chunks_exact(3).enumerate() {
        if let Some(part) = mesh.triangle_parts.get(index) {
            for &position in triangle {
                if let Some(slot) = parts.get_mut(position as usize) {
                    *slot = *part;
                }
            }
        }
    }
    for (index, segment) in mesh.edges.chunks_exact(2).enumerate() {
        if let Some(part) = mesh.segment_parts.get(index) {
            for &position in segment {
                if let Some(slot) = parts.get_mut(position as usize) {
                    *slot = *part;
                }
            }
        }
    }
    for (index, &position) in mesh.vertices.iter().enumerate() {
        if let Some(part) = mesh.vertex_parts.get(index) {
            if let Some(slot) = parts.get_mut(position as usize) {
                *slot = *part;
            }
        }
    }
    parts
}

/// Flat-shade `triangles`: one unrolled vertex per index, each carrying its triangle's
/// face normal. Malformed triangles (an out-of-range index) are skipped.
/// An overlay's occluded ink: the same hue with alpha scaled by `alpha` (the item's
/// [`ghost_alpha`](ShapeItem::ghost_alpha), defaulting to [`GHOST_SURFACE_ALPHA`]).
fn ghosted(color: [f32; 4], alpha: f32) -> [f32; 4] {
    [color[0], color[1], color[2], color[3] * alpha]
}

fn flat_surface(
    positions: &[[f32; 3]],
    uvs: &[[f32; 2]],
    triangles: &[u32],
    parts: &[u32],
) -> Geometry {
    let mut vertices = Vec::with_capacity(triangles.len());
    let mut indices = Vec::with_capacity(triangles.len());
    for tri in triangles.chunks_exact(3) {
        let (Some(a), Some(b), Some(c)) = (
            positions.get(tri[0] as usize).copied(),
            positions.get(tri[1] as usize).copied(),
            positions.get(tri[2] as usize).copied(),
        ) else {
            continue;
        };
        let normal = face_normal(a, b, c);
        for &index in tri {
            let Some(position) = positions.get(index as usize) else {
                continue;
            };
            indices.push(vertices.len() as u32);
            vertices.push(Vertex {
                position: *position,
                normal,
                uv: uvs.get(index as usize).copied().unwrap_or([0.0, 0.0]),
                part_idx: parts.get(index as usize).copied().unwrap_or(0),
                color: [1.0, 1.0, 1.0, 1.0],
            });
        }
    }
    Geometry { vertices, indices }
}

/// The unit normal of triangle `abc` (the cross product, normalised).
fn face_normal(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len > f32::EPSILON {
        [n[0] / len, n[1] / len, n[2] / len]
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// A fresh mesh identity for the stage.
///
/// The ids start at a high base so they never collide with the inventor compiler's
/// per-frame `0..n` mesh ids — both stacks share the renderer's `(MeshId, Generation)`
/// upload cache, and a collision would bind the wrong upload.
fn next_mesh_id() -> MeshId {
    static NEXT: AtomicU64 = AtomicU64::new(1 << 40);
    MeshId(NEXT.fetch_add(1, Ordering::Relaxed))
}

/// The shift when `transform` and `base` differ **only** in their translation, i.e. one
/// is the other moved: `transform = translate(shift) * base`.
///
/// A null for any rotation or scale, so a caller that needs an exact box falls back to
/// measuring. Matrices are row-major, so the linear part is everything but `m[3]`,
/// `m[7]` and `m[11]`.
fn translation_between(base: &Matrix4, transform: &Matrix4) -> Option<[f32; 3]> {
    let (a, b) = (&base.m, &transform.m);
    for index in [0, 1, 2, 4, 5, 6, 8, 9, 10] {
        if (a[index] - b[index]).abs() > 1.0e-9 {
            return None;
        }
    }
    Some([
        (b[3] - a[3]) as f32,
        (b[7] - a[7]) as f32,
        (b[11] - a[11]) as f32,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A triangle with its three edges, no per-vertex normals.
    fn triangle_item() -> ShapeItem {
        ShapeItem::new(7).with_shape(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            vec![],
            vec![0, 1, 2],
            vec![0, 1, 1, 2, 2, 0],
        )
    }

    fn emit(item: &ShapeItem) -> RenderQueue {
        let mut queue = RenderQueue::default();
        item.emit(&mut queue);
        queue
    }

    /// The gizmo datum: a declared origin wins, the bounding-box corner is the fallback.
    #[test]
    fn the_anchor_is_the_declared_origin_or_the_bounding_box_corner() {
        let item = triangle_item();
        assert_eq!(
            item.anchor(),
            Some(Vector3::zero()),
            "no origin: the bounding-box minimum"
        );
        let placed = item.with_origin(Some([5.0, 6.0, 7.0]));
        assert_eq!(placed.anchor(), Some(Vector3::new(5.0, 6.0, 7.0)));
    }

    #[test]
    fn shaded_emits_one_triangle_packet() {
        let item = triangle_item().with_draw_mode(DrawMode::Shaded);
        let queue = emit(&item);
        assert_eq!(queue.len(), 1);
        let packet = &queue.packets[0];
        assert_eq!(packet.topology, Topology::Triangles);
        assert_eq!(packet.state.color, item.surface_color());
        assert_eq!(packet.state.id, PickId(7));
        assert!(packet.geometry.is_some(), "a fresh compile is a cache miss");
        // Flat-shaded: one unrolled vertex per index.
        assert_eq!(packet.geometry.as_ref().unwrap().vertices.len(), 3);
        assert_eq!(packet.geometry.as_ref().unwrap().indices, vec![0, 1, 2]);
    }

    #[test]
    fn shaded_with_edges_emits_surface_then_wire() {
        let item = triangle_item().with_draw_mode(DrawMode::ShadedWithEdges);
        let queue = emit(&item);
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.packets[0].topology, Topology::Triangles);
        assert_eq!(queue.packets[0].state.color, item.surface_color());
        assert_eq!(queue.packets[1].topology, Topology::Lines);
        assert_eq!(queue.packets[1].state.color, item.edge_color());
    }

    /// The world box is cached against its transform: a move shifts it exactly (the
    /// per-frame case of a drag), and a rotation re-measures, so the box stays the true
    /// world box rather than the turned corners of the old one.
    #[test]
    fn the_world_bounds_follow_a_move_and_a_rotation() {
        use ferrocad_types::Rotation;

        let mut item = triangle_item();
        assert_eq!(
            item.world_bounds(),
            Some(([0.0, 0.0, 0.0], [1.0, 1.0, 0.0])),
            "the local box"
        );

        item.set_placement(Placement::new(
            Vector3::new(2.0, 0.0, 0.0),
            Rotation::identity(),
        ));
        assert_eq!(
            item.world_bounds(),
            Some(([2.0, 0.0, 0.0], [3.0, 1.0, 0.0])),
            "a move shifts the cached box"
        );

        // A quarter turn about Z maps `(x, y)` to `(-y, x)`, so the local box
        // `0..1 x 0..1` becomes `-1..0 x 0..1` before the placement's translation.
        item.set_placement(Placement::new(
            Vector3::new(2.0, 0.0, 0.0),
            Rotation::from_axis_angle(&Vector3::new(0.0, 0.0, 1.0), std::f64::consts::FRAC_PI_2),
        ));
        let (min, max) = item.world_bounds().expect("the triangle still has a box");
        assert!(
            (min[0] - 1.0).abs() < 1e-5 && (max[0] - 2.0).abs() < 1e-5,
            "a rotation re-measures: {min:?} .. {max:?}"
        );
        assert!(
            (min[1] - 0.0).abs() < 1e-5 && (max[1] - 1.0).abs() < 1e-5,
            "the turned box's y is its old x: {min:?} .. {max:?}"
        );
    }

    #[test]
    fn the_default_entity_colors_are_the_tokens() {
        let item = ShapeItem::new(1);
        assert_eq!(item.surface_color(), theme::GLASS_SHADE);
        assert_eq!(item.edge_color(), theme::EDGE_FRONT);
        assert!(!item.ghost_edges(), "overlays and gizmos must opt in");
    }

    #[test]
    fn a_two_tone_surface_carries_its_shade() {
        let item = triangle_item().with_shade_color(theme::GLASS_SHADE);
        let queue = emit(&item);
        assert_eq!(queue.packets[0].state.shade, theme::GLASS_SHADE);
        let plain = emit(&triangle_item());
        assert_eq!(plain.packets[0].state.shade, [0.0; 4]);
    }

    #[test]
    fn the_lit_surface_opt_in_marks_only_the_surface_packet() {
        let item = triangle_item().with_lit_surface();
        assert!(item.lit_surface());
        let queue = emit(&item);
        assert!(
            queue.packets[0].state.lit_surface,
            "the surface takes the material lighting"
        );
        assert!(
            queue.packets[1..]
                .iter()
                .all(|packet| !packet.state.lit_surface),
            "the wire and highlight passes stay inks"
        );
        assert!(
            !emit(&triangle_item()).packets[0].state.lit_surface,
            "overlays stay on the legacy path by default"
        );
    }

    #[test]
    fn ghost_edges_emit_a_depth_greater_pass() {
        let item = triangle_item()
            .with_draw_mode(DrawMode::ShadedWithEdges)
            .with_ghost_edges();
        let queue = emit(&item);
        assert_eq!(queue.len(), 3, "surface, front wire, ghost wire");
        let ghost = &queue.packets[2];
        assert_eq!(ghost.topology, Topology::Lines);
        assert_eq!(ghost.state.depth, GHOST_DEPTH);
        assert_eq!(ghost.state.color, theme::EDGE_OCCLUDED);
        assert!(!ghost.state.pickable, "the ghost pass never picks");
        assert_eq!(
            queue.packets[1].state.depth,
            DepthState::default(),
            "the front wire keeps the normal test"
        );
    }

    #[test]
    fn a_ghost_surface_emits_a_dimmed_greater_pass() {
        let item = triangle_item()
            .with_draw_mode(DrawMode::ShadedWithEdges)
            .with_surface_color([0.2, 0.4, 0.8, 1.0])
            .with_edge_color([0.6, 0.7, 0.8, 0.5])
            .with_blended_surface()
            .with_ghost_surface();
        let queue = emit(&item);
        assert_eq!(
            queue.len(),
            4,
            "surface, ghost surface, wire, ghost wire"
        );
        assert_eq!(
            queue.packets[0].state.depth, BLENDED_DEPTH,
            "the visible pass blends"
        );
        let ghost = &queue.packets[1];
        assert_eq!(ghost.topology, Topology::Triangles);
        assert_eq!(ghost.state.depth, GHOST_DEPTH);
        assert_eq!(ghost.state.color, ghosted(item.surface_color(), item.ghost_alpha()));
        assert_eq!(ghost.state.color[3], GHOST_SURFACE_ALPHA);
        assert!(!ghost.state.pickable);

        let ghost_wire = &queue.packets[3];
        assert_eq!(ghost_wire.topology, Topology::Lines);
        assert_eq!(ghost_wire.state.depth, GHOST_DEPTH);
        assert_eq!(
            ghost_wire.state.color,
            ghosted(item.edge_color(), item.ghost_alpha())
        );
        assert_eq!(ghost_wire.state.color[3], 0.5 * GHOST_SURFACE_ALPHA);
        assert!(!ghost_wire.state.pickable);
    }

    #[test]
    fn a_default_item_ghosts_at_the_surface_token() {
        let item = ShapeItem::new(1);
        assert_eq!(item.ghost_alpha(), GHOST_SURFACE_ALPHA);
    }

    #[test]
    fn a_custom_ghost_alpha_scales_both_ghost_packets() {
        let item = triangle_item()
            .with_draw_mode(DrawMode::ShadedWithEdges)
            .with_surface_color([0.2, 0.4, 0.8, 1.0])
            .with_edge_color([0.6, 0.7, 0.8, 0.5])
            .with_blended_surface()
            .with_ghost_surface()
            .with_ghost_alpha(0.5);
        let queue = emit(&item);
        assert_eq!(item.ghost_alpha(), 0.5);
        assert_eq!(queue.packets[1].state.color[3], 0.5, "1.0 × 0.5");
        assert_eq!(
            queue.packets[3].state.color[3],
            0.25,
            "0.5 × 0.5"
        );
    }

    #[test]
    fn set_ghost_alpha_clamps_to_the_unit_interval() {
        let mut item = ShapeItem::new(1);
        item.set_ghost_alpha(2.0);
        assert_eq!(item.ghost_alpha(), 1.0);
        item.set_ghost_alpha(-1.0);
        assert_eq!(item.ghost_alpha(), 0.0);
    }

    #[test]
    fn wireframe_emits_only_lines() {
        let item = triangle_item().with_draw_mode(DrawMode::Wireframe);
        let queue = emit(&item);
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.packets[0].topology, Topology::Lines);
        assert_eq!(queue.packets[0].state.color, item.edge_color());
    }

    #[test]
    fn part_ids_reach_the_surface_and_wire_vertices() {
        let parts = vec![4, 4, 1, 1];
        let item = ShapeItem::new(3)
            .with_mesh(
                vec![
                    [0.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [1.0, 1.0, 0.0],
                ],
                Vec::new(),
                vec![0, 1, 2, 1, 3, 2],
                vec![0, 1, 3, 2],
                parts.clone(),
            )
            .with_draw_mode(DrawMode::ShadedWithEdges);
        assert_eq!(item.parts(), parts.as_slice());

        let queue = emit(&item);
        let surface = queue
            .packets
            .iter()
            .find(|packet| packet.topology == Topology::Triangles)
            .expect("a surface packet");
        let geometry = surface.geometry.as_ref().expect("fresh geometry");
        // Flat-shaded: each unrolled vertex carries its source position's part.
        let ids: Vec<u32> = geometry.vertices.iter().map(|v| v.part_idx).collect();
        assert_eq!(ids, vec![4, 4, 1, 4, 1, 1]);

        let wire = queue
            .packets
            .iter()
            .find(|packet| packet.topology == Topology::Lines)
            .expect("a wire packet");
        let geometry = wire.geometry.as_ref().expect("fresh geometry");
        assert_eq!(geometry.vertices[0].part_idx, 4);
        assert_eq!(geometry.vertices[2].part_idx, 1);
    }

    /// Two faces (parts 0 and 1), one edge (part 2) and one vertex (part 3).
    fn two_part_tessellation() -> ferrocad_geom::Tessellation {
        ferrocad_geom::Tessellation {
            positions: vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
            ],
            normals: Vec::new(),
            triangles: vec![0, 1, 2, 3, 4, 5],
            triangle_parts: vec![0, 1],
            edges: vec![6, 7],
            segment_parts: vec![2],
            vertices: vec![8],
            vertex_parts: vec![3],
            parts: vec![
                "Face1".to_string(),
                "Face2".to_string(),
                "Edge1".to_string(),
                "Vertex1".to_string(),
            ],
        }
    }

    #[test]
    fn a_tessellation_becomes_a_pickable_stage_item() {
        let mesh = two_part_tessellation();
        let item = ShapeItem::from_tessellation(7, &mesh)
            .with_draw_mode(DrawMode::ShadedWithEdges)
            .with_vertices(true);

        assert_eq!(item.entity_id(), 7);
        assert_eq!(item.parts(), &[0, 0, 0, 1, 1, 1, 2, 2, 3]);
        assert_eq!(item.part_name(2), Some("Edge1"));
        assert_eq!(item.part_name(9), None);
        assert_eq!(item.vertices(), &[8]);

        let queue = emit(&item);
        assert_eq!(queue.len(), 3, "surface, wire and points");
        let points = queue
            .packets
            .iter()
            .find(|packet| packet.topology == Topology::Points)
            .expect("a points packet");
        let geometry = points.geometry.as_ref().expect("fresh geometry");
        assert_eq!(geometry.vertices.len(), 1);
        assert_eq!(geometry.vertices[0].part_idx, 3);
    }

    #[test]
    fn an_edge_name_resolves_to_its_polyline() {
        let item = ShapeItem::from_tessellation(7, &two_part_tessellation());
        assert_eq!(
            item.edge_polyline("Edge1"),
            Some(vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]])
        );
        assert_eq!(item.edge_polyline("Face1"), None, "a face has no wire run");
        assert_eq!(item.edge_polyline("Edge9"), None, "no such part");
    }

    #[test]
    fn an_edge_polyline_chains_its_segments_in_order() {
        let mesh = ferrocad_geom::Tessellation {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            normals: vec![],
            triangles: vec![],
            triangle_parts: vec![],
            // The second segment is emitted reversed.
            edges: vec![0, 1, 2, 1],
            segment_parts: vec![0, 0],
            vertices: vec![],
            vertex_parts: vec![],
            parts: vec!["Edge1".to_string()],
        };
        let item = ShapeItem::from_tessellation(7, &mesh);
        assert_eq!(
            item.edge_polyline("Edge1"),
            Some(vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]])
        );
    }

    #[test]
    fn a_highlight_draws_only_the_selected_part() {
        let mesh = two_part_tessellation();
        let item = ShapeItem::from_tessellation(7, &mesh)
            .with_draw_mode(DrawMode::ShadedWithEdges)
            .with_highlight([1, 2]);

        let queue = emit(&item);
        assert_eq!(
            queue.len(),
            4,
            "base surface, base wire, highlight tint, highlight wire"
        );
        // The base passes stay, and stay ahead of the highlight so the natural surface
        // and its own edges remain visible through the tint.
        assert_eq!(queue.packets[0].topology, Topology::Triangles);
        assert_eq!(queue.packets[0].state.color, item.surface_color());
        assert_eq!(queue.packets[1].topology, Topology::Lines);
        assert_eq!(queue.packets[1].state.color, item.edge_color());

        let tint = queue
            .packets
            .iter()
            .find(|packet| {
                packet.topology == Topology::Triangles && packet.state.color == HIGHLIGHT_TINT
            })
            .expect("a highlight surface packet");
        assert_eq!(tint.state.depth_bias, HIGHLIGHT_DEPTH_BIAS);
        assert_eq!(tint.state.depth, HIGHLIGHT_DEPTH);
        assert_eq!(
            tint.state.shade, [0.0; 4],
            "the tint is single-colour so every facet gets the cyan"
        );
        assert!(
            !tint.state.depth.write,
            "the tint must not occlude the wire drawn after it"
        );
        let geometry = tint.geometry.as_ref().expect("fresh geometry");
        assert_eq!(geometry.vertices.len(), 3, "only the part-1 triangle");
        assert!(geometry.vertices.iter().all(|vertex| vertex.part_idx == 1));

        let wire = queue
            .packets
            .iter()
            .find(|packet| {
                packet.topology == Topology::Lines && packet.state.color == HIGHLIGHT_COLOR
            })
            .expect("a highlight wire packet");
        assert_eq!(wire.state.depth_bias, HIGHLIGHT_WIRE_DEPTH_BIAS);
        let geometry = wire.geometry.as_ref().expect("fresh geometry");
        // Only the selected edge is carried: the run is re-indexed onto the positions it
        // names, so a highlight on a million-vertex body is a two-vertex buffer.
        assert_eq!(geometry.indices.len(), 2, "one segment");
        let drawn: Vec<[f32; 3]> = geometry
            .indices
            .iter()
            .map(|&index| geometry.vertices[index as usize].position)
            .collect();
        assert_eq!(drawn, vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
        assert!(
            geometry
                .indices
                .iter()
                .all(|&index| geometry.vertices[index as usize].part_idx == 2)
        );
    }

    /// The highlight passes are cut from the geometry, so a rewrite rebuilds them: the
    /// selected part ids may not even exist in the new buffers.
    #[test]
    fn rewriting_the_geometry_rebuilds_the_highlight() {
        let mesh = two_part_tessellation();
        let mut item = ShapeItem::from_tessellation(7, &mesh)
            .with_draw_mode(DrawMode::ShadedWithEdges)
            .with_highlight([1]);
        assert!(
            emit(&item)
                .packets
                .iter()
                .any(|packet| packet.state.color == HIGHLIGHT_TINT),
            "the selected face is tinted"
        );

        // A plain triangle: one part, so nothing carries part 1 any more.
        item.set_shape(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            vec![],
            vec![0, 1, 2],
            vec![],
        );
        assert!(
            !emit(&item)
                .packets
                .iter()
                .any(|packet| packet.state.color == HIGHLIGHT_TINT),
            "the stale tint from the old buffers is gone"
        );
    }

    #[test]
    fn clearing_the_highlight_removes_the_packet() {
        let mesh = two_part_tessellation();
        let mut item = ShapeItem::from_tessellation(7, &mesh).with_highlight([0, 1]);
        assert_eq!(emit(&item).len(), 2, "surface + highlight surface");

        item.set_highlight(std::iter::empty());
        assert!(item.highlight().is_empty());
        assert_eq!(emit(&item).len(), 1, "surface only");
    }

    #[test]
    fn supplied_normals_are_indexed() {
        let normals = vec![[0.0, 0.0, 1.0]; 3];
        let item = ShapeItem::new(1).with_shape(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals.clone(),
            vec![0, 1, 2],
            vec![],
        );
        let queue = emit(&item);
        let geometry = queue.packets[0].geometry.as_ref().unwrap();
        // Indexed: one vertex per position, not unrolled.
        assert_eq!(geometry.vertices.len(), 3);
        assert_eq!(geometry.vertices[1].normal, normals[1]);
    }

    #[test]
    fn mesh_ids_are_unique_stable_and_high() {
        let item = triangle_item().with_draw_mode(DrawMode::ShadedWithEdges);
        let first = emit(&item);
        let second = emit(&item);
        // Stable across compiles, and distinct for the surface and the wire.
        assert_eq!(first.packets[0].mesh_id, second.packets[0].mesh_id);
        assert_eq!(first.packets[1].mesh_id, second.packets[1].mesh_id);
        assert_ne!(first.packets[0].mesh_id, first.packets[1].mesh_id);
        // Distinct from another item, and clear of the inventor compiler's low ids.
        let other = emit(&triangle_item());
        assert_ne!(first.packets[0].mesh_id, other.packets[0].mesh_id);
        assert!(first.packets[0].mesh_id.0 >= 1 << 40);
    }

    #[test]
    fn set_shape_bumps_the_generation() {
        let mut item = triangle_item();
        assert_eq!(item.generation(), Generation(1));
        let before = emit(&item).packets[0].mesh_id;
        item.set_shape(vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], vec![], vec![0, 1, 2], vec![]);
        assert_eq!(item.generation(), Generation(2));
        assert_eq!(
            emit(&item).packets[0].mesh_id,
            before,
            "a rewrite the item owns replaces its upload instead of adding one"
        );
    }

    /// Re-emitting an item is a pointer copy: the passes are a function of the buffers,
    /// so they are built on the first emit and shared from then on. That is what makes a
    /// queue rebuild (a commit, a highlight, `published_stage`) independent of the
    /// triangle count.
    #[test]
    fn a_re_emit_shares_the_emitted_geometry() {
        let item = triangle_item().with_draw_mode(DrawMode::ShadedWithEdges);
        let first = emit(&item);
        let second = emit(&item);
        assert_eq!(first.len(), second.len());
        for (a, b) in first.packets.iter().zip(&second.packets) {
            assert!(
                Arc::ptr_eq(
                    a.geometry.as_ref().expect("emitted"),
                    b.geometry.as_ref().expect("emitted")
                ),
                "the second emit reuses the buffers"
            );
        }

        // A geometry rewrite builds new buffers (and a new generation).
        let mut rewritten = item.clone();
        rewritten.set_shape(
            vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]],
            vec![],
            vec![0, 1, 2],
            vec![],
        );
        let third = emit(&rewritten);
        assert!(!Arc::ptr_eq(
            first.packets[0].geometry.as_ref().expect("emitted"),
            third.packets[0].geometry.as_ref().expect("emitted")
        ));
    }

    /// Rewriting geometry another item is still drawing gives the rewriter a geometry of
    /// its own — with its own mesh ids, or two live generations would share one cache
    /// entry in the renderer.
    #[test]
    fn rewriting_a_shared_geometry_allocates_a_new_one() {
        let mut item = triangle_item().with_draw_mode(DrawMode::ShadedWithEdges);
        let observer = item.clone();
        let before = emit(&item).packets[0].mesh_id;

        item.set_shape(
            vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]],
            vec![],
            vec![0, 1, 2],
            vec![],
        );
        assert_ne!(
            emit(&item).packets[0].mesh_id,
            before,
            "a shared rewrite is a new upload, not a replaced one"
        );
        assert_eq!(
            emit(&observer).packets[0].mesh_id,
            before,
            "the item it shared with still draws its own geometry"
        );
        assert_eq!(
            observer.positions(),
            &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
        );
    }

    #[test]
    fn a_non_selectable_item_has_the_default_pick_id() {
        let item = triangle_item().with_selectable(false);
        assert_eq!(emit(&item).packets[0].state.id, PickId::default());
    }

    #[test]
    fn empty_geometry_emits_nothing() {
        let item = ShapeItem::new(1).with_draw_mode(DrawMode::ShadedWithEdges);
        assert!(emit(&item).is_empty());
    }

    #[test]
    fn the_placement_becomes_the_world_transform() {
        use ferrocad_types::{Rotation, Vector3};
        let placement = Placement::new(Vector3::new(1.0, 2.0, 3.0), Rotation::identity());
        let item = triangle_item().with_placement(placement);
        assert_eq!(emit(&item).packets[0].state.world_transform, placement.to_matrix());
    }

    fn skin_program() -> Arc<ShaderProgram> {
        Arc::new(ShaderProgram::from_source(
            "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ))
    }

    #[test]
    fn an_authored_program_rides_every_packet() {
        let program = skin_program();
        let item = triangle_item()
            .with_draw_mode(DrawMode::ShadedWithEdges)
            .with_program(Arc::clone(&program));
        let queue = emit(&item);
        assert_eq!(queue.len(), 2);
        for packet in &queue.packets {
            let carried = packet
                .state
                .program
                .as_ref()
                .expect("the authored program is attached");
            assert_eq!(carried.hash(), program.hash());
        }
        assert_eq!(item.program().map(|p| p.hash()), Some(program.hash()));
    }

    #[test]
    fn an_item_without_a_program_emits_none() {
        let item = triangle_item();
        assert!(item.program().is_none());
        for packet in emit(&item).packets {
            assert!(packet.state.program.is_none());
        }
    }

    #[test]
    fn the_ghost_pass_carries_the_same_program() {
        let program = skin_program();
        let mut item = triangle_item()
            .with_draw_mode(DrawMode::Shaded)
            .with_ghost_surface()
            .with_program(Arc::clone(&program));
        let queue = emit(&item);
        assert_eq!(queue.len(), 2, "surface and its ghost");
        for packet in &queue.packets {
            let carried = packet
                .state
                .program
                .as_ref()
                .expect("both passes keep the program");
            assert_eq!(carried.hash(), program.hash());
        }

        // Clearing the program is a state change: the next emit carries none.
        item.set_program(None);
        assert!(item.program().is_none());
        for packet in emit(&item).packets {
            assert!(packet.state.program.is_none());
        }
    }
}
