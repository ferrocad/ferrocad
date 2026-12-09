//! The visual-language token table (V0 of `docs/developer/interaction/visual-language.md`).
//!
//! Two representations, one namesake:
//!
//! * [`draw`] — **linear** RGBA, the renderer's draw contract;
//! * [`ui`] — packed sRGB (`0xRRGGBBAA`), what gpui binds.
//!
//! The navigation cube's palette is the third table, [`navicube`]: moved here as-is,
//! mostly sRGB-normalised `[f32; 4]`, not yet normalised onto either representation
//! (`docs/developer/interaction/visual-language.md` §1.6, V0b).
//!
//! A token is a constant here, never a literal at a call site. The tests keep the
//! two representations in step, and [`linear_from_srgb_hex`] /
//! [`srgb_hex_from_linear`] are the round trip between them.
//!
//! The crate is a leaf: no gpui, no wgpu, no kernel. Every GUI crate in the
//! workspace can depend on it without inverting the graph.

pub mod draw;
pub mod navicube;
pub mod ui;

pub use draw::{
    ScenePresetId, ScenePresetTokens, linear_from_srgb_hex, srgb_hex_from_linear,
};

#[cfg(test)]
mod tests {
    use crate::draw::{self, linear_from_srgb_hex, srgb_hex_from_linear};
    use crate::ui;

    fn close(actual: [f32; 4], expected: [f32; 4]) {
        for (actual, expected) in actual.into_iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
        }
    }

    /// The draw table is the linear form of the authored sRGB hex.
    #[test]
    fn the_draw_tokens_are_the_linear_forms_of_their_hex() {
        close(linear_from_srgb_hex(0x0f1218), draw::CANVAS_VOID);
        close(linear_from_srgb_hex(0x161b22), draw::CANVAS_FAR);
        close(linear_from_srgb_hex(0x151a24), draw::GLASS_SHADE);
        close(linear_from_srgb_hex(0x555c67), draw::GLASS_TOP);
    }

    /// The round trip: each draw token returns to the hex it was authored from, and
    /// the hex converts back to the same RGB. Alpha is a per-token choice (an edge
    /// carries 0.62), so it is not part of the hex round trip.
    #[test]
    fn every_draw_token_round_trips_to_its_hex() {
        for (linear, hex) in [
            (draw::CANVAS_VOID, 0x0f1218),
            (draw::CANVAS_FAR, 0x161b22),
            (draw::GLASS_SHADE, 0x151a24),
            (draw::GLASS_TOP, 0x555c67),
            (draw::EDGE_FRONT, 0xd6e0f0),
            (draw::EDGE_OCCLUDED, 0xd6e0f0),
            (draw::GRID_INK, 0x94a3b8),
            (draw::AXIS_X, 0xf87171),
            (draw::AXIS_Y, 0x4ade80),
            (draw::AXIS_Z, 0x38bdf8),
            (draw::PREVIEW_INK, 0xa78bfa),
            (draw::ADDITIVE_INK, 0xf59e0b),
            (draw::SUBTRACTIVE_INK, 0xef4444),
        ] {
            assert_eq!(srgb_hex_from_linear(linear), hex);
            let back = linear_from_srgb_hex(hex);
            close(
                [linear[0], linear[1], linear[2], back[3]],
                back,
            );
        }
    }

    /// The edge tokens share the front RGB and differ only in alpha.
    #[test]
    fn the_edge_tokens_share_the_front_rgb_and_differ_only_in_alpha() {
        let linear = linear_from_srgb_hex(0xd6e0f0);
        close(
            draw::EDGE_FRONT,
            [linear[0], linear[1], linear[2], 0.62],
        );
        close(
            draw::EDGE_OCCLUDED,
            [linear[0], linear[1], linear[2], 0.10],
        );
        assert_eq!(draw::GHOST_ALPHA, draw::EDGE_OCCLUDED[3]);
    }

    /// A UI token is packed sRGB: opaque `0xRRGGBB`, translucent `0xRRGGBBAA`.
    #[test]
    fn the_ui_tokens_are_packed_srgb() {
        assert_eq!(ui::FG, 0xd8dbe0);
        assert_eq!(ui::MUTED, 0x8b919a);
        assert_eq!(ui::DOT_INACTIVE, 0x8b919a4d, "MUTED at 30%");
        assert_eq!(ui::ROW_HOVER, 0xffffff14, "8% white, the hairline family");
        assert_eq!(ui::CHROME_LINE, 0xffffff14);
        assert_eq!(ui::ACTIVE_ACCENT, 0x38bdf8);
        assert_eq!(ui::CHROME_ACTIVE, 0x67d7ff);
        assert_eq!(ui::DOCK_BG, 0x16181de6);
        assert_eq!(ui::DOCK_BORDER, 0xffffff1f);
        assert_eq!(ui::CHROME_ACTIVE_BG, 0x1b2b3855, "the active chrome fill");
    }

    /// Where the two tables name the same colour, they agree.
    #[test]
    fn the_ui_and_draw_tables_agree_on_shared_colours() {
        // The glass is the one colour authored in both representations: the pill's
        // sRGB tint and the renderer's linear shade.
        let glass = linear_from_srgb_hex((ui::GLASS & 0xffffff00) >> 8);
        close(glass, draw::GLASS_SHADE);
        assert_eq!(srgb_hex_from_linear(draw::GLASS_SHADE), 0x151a24);

        // The operation accent and the preview ink are now tokens on both sides, so the
        // ghost, the widget and the stem cannot drift apart again.
        for (linear, hex) in [
            (draw::GRID_INK, ui::GRID_INK),
            (draw::AXIS_X, ui::AXIS_X),
            (draw::AXIS_Y, ui::AXIS_Y),
            (draw::AXIS_Z, ui::AXIS_Z),
            (draw::PREVIEW_INK, ui::PREVIEW_INK),
            (draw::ADDITIVE_INK, ui::PUSH_PULL_COLOR),
            (draw::SUBTRACTIVE_INK, ui::SUBTRACT_COLOR),
        ] {
            close(linear, linear_from_srgb_hex(hex));
            assert_eq!(srgb_hex_from_linear(linear), hex);
        }
    }

    /// The default preset **is** today's table: a preset switch is the only way the
    /// default look moves.
    #[test]
    fn the_default_preset_is_the_existing_draw_table() {
        let tokens = draw::ScenePresetId::default().tokens();
        assert_eq!(tokens.canvas_void, draw::CANVAS_VOID);
        assert_eq!(tokens.canvas_far, draw::CANVAS_FAR);
        assert_eq!(tokens.glass_top, draw::GLASS_TOP);
        assert_eq!(tokens.glass_shade, draw::GLASS_SHADE);
        assert_eq!(tokens.edge_front, draw::EDGE_FRONT);
        assert_eq!(tokens.edge_occluded, draw::EDGE_OCCLUDED);
        assert_eq!(tokens.grid_major_alpha_scale, 1.0);
    }

    /// `FlatVoid` removes the gradient's falloff and moves nothing else.
    #[test]
    fn flat_void_differs_from_void_gradient_only_in_the_far_canvas() {
        let gradient = draw::ScenePresetId::VoidGradient.tokens();
        let flat = draw::ScenePresetId::FlatVoid.tokens();
        assert_eq!(flat.canvas_void, gradient.canvas_void);
        assert_eq!(flat.canvas_far, gradient.canvas_void, "one flat void");
        assert_eq!(flat.glass_top, gradient.glass_top);
        assert_eq!(flat.glass_shade, gradient.glass_shade);
        assert_eq!(flat.edge_front, gradient.edge_front);
        assert_eq!(flat.edge_occluded, gradient.edge_occluded);
        assert_eq!(flat.grid_major_alpha_scale, gradient.grid_major_alpha_scale);
    }

    /// Every preset's tokens name the sRGB hex they were authored from, so the three
    /// tables cannot drift from the design note.
    #[test]
    fn every_preset_round_trips_its_tokens_to_srgb() {
        for preset in draw::ScenePresetId::ALL {
            let tokens = preset.tokens();
            let expected = match preset {
                draw::ScenePresetId::VoidGradient => [
                    (tokens.canvas_void, 0x0f1218),
                    (tokens.canvas_far, 0x161b22),
                    (tokens.glass_top, 0x555c67),
                    (tokens.glass_shade, 0x151a24),
                    (tokens.edge_front, 0xd6e0f0),
                    (tokens.edge_occluded, 0xd6e0f0),
                ],
                draw::ScenePresetId::FlatVoid => [
                    (tokens.canvas_void, 0x0f1218),
                    (tokens.canvas_far, 0x0f1218),
                    (tokens.glass_top, 0x555c67),
                    (tokens.glass_shade, 0x151a24),
                    (tokens.edge_front, 0xd6e0f0),
                    (tokens.edge_occluded, 0xd6e0f0),
                ],
                draw::ScenePresetId::Inspection => [
                    (tokens.canvas_void, 0x1a202c),
                    (tokens.canvas_far, 0x2d3748),
                    (tokens.glass_top, 0x647082),
                    (tokens.glass_shade, 0x232b3a),
                    (tokens.edge_front, 0x38bdf8),
                    (tokens.edge_occluded, 0x38bdf8),
                ],
            };
            for (linear, hex) in expected {
                let back = linear_from_srgb_hex(hex);
                close([linear[0], linear[1], linear[2], back[3]], back);
                assert_eq!(
                    srgb_hex_from_linear(linear),
                    hex,
                    "{} {hex:06x}",
                    preset.label()
                );
            }
        }
    }

    /// A preset's two edge tokens are one RGB with two alphas.
    #[test]
    fn a_presets_edge_tokens_share_rgb_and_differ_only_in_alpha() {
        for preset in draw::ScenePresetId::ALL {
            let tokens = preset.tokens();
            assert_eq!(
                [tokens.edge_front[0], tokens.edge_front[1], tokens.edge_front[2]],
                [
                    tokens.edge_occluded[0],
                    tokens.edge_occluded[1],
                    tokens.edge_occluded[2]
                ],
                "{}",
                preset.label()
            );
            assert!(tokens.edge_front[3] > tokens.edge_occluded[3]);
        }
    }

    /// `Inspection` is the only preset that brightens the grid's major level.
    #[test]
    fn only_inspection_scales_the_major_grid_level() {
        assert_eq!(draw::ScenePresetId::VoidGradient.tokens().grid_major_alpha_scale, 1.0);
        assert_eq!(draw::ScenePresetId::FlatVoid.tokens().grid_major_alpha_scale, 1.0);
        assert!(draw::ScenePresetId::Inspection.tokens().grid_major_alpha_scale > 1.0);
    }
}
