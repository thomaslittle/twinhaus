//! Headless tests for the home document, prefabs, roofs and revision history.
//! The in-app end-to-end suite (`TWINHAUS_SELFTEST=1`) covers the UI, input
//! and agent paths against a throwaway data directory.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::home::{self, Home};
use crate::house::{History, House};
use crate::prefabs::{self, Params};
use crate::scene_meta::{self, Mount, Roof, SceneMeta};

#[cfg(target_os = "windows")]
pub(crate) fn native_graphics_test_lock() -> std::sync::MutexGuard<'static, ()> {
    // WinRT PDF rendering and the D3D11 shader test share process-wide DXGI state.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn template() -> SceneMeta {
    scene_meta::load(Path::new("assets")).expect("assets/scene.json")
}

fn apply(home: &mut Home, ops: Value) -> Vec<(bool, String)> {
    let t = template();
    let ops = ops.as_array().cloned().unwrap();
    let (out, _) = home::apply(home, &ops, &t);
    out.into_iter().map(|o| (o.ok, o.text)).collect()
}

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("twinhaus-test-{tag}-{}-{}", std::process::id(), crate::house::now()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

// ---- the reported bug: resizing the sample emptied the room ------------------

#[test]
fn resizing_the_sample_keeps_every_piece() {
    let t = template();
    let mut h = Home::sample();
    let n0 = h.count(&t);
    assert!(n0 >= 15, "sample has {n0} pieces");
    let out = apply(
        &mut h,
        json!([
            {"room": {"size": [16, 10, 10], "walls": "foil", "floor": "oak"}},
            {"add": {"kind": "box", "id": "loft", "size": [3.7, 0.4, 10], "at": [14.1, 5]}},
            {"move": {"id": "loft", "at": [14.1, 5], "y": 6.1}}
        ]),
    );
    assert!(out.iter().all(|o| o.0), "{out:?}");
    assert!(h.template.is_some(), "template must survive a resize");
    assert_eq!(h.count(&t), n0 + 1);
    let c = home::compile(&h, Some(&t));
    assert_eq!(c.meta.entities.len(), n0 + 1);
    assert!(c.shell.is_some(), "a resized sample gets a generated shell");
    assert!(c.meta.index("bed").is_some() && c.meta.index("desk").is_some());
}

#[test]
fn untouched_sample_uses_the_authored_shell() {
    let t = template();
    let h = Home::sample();
    assert!(h.uses_template_shell());
    assert!(home::compile(&h, Some(&t)).shell.is_none());
    let mut refinished = Home::sample();
    apply(&mut refinished, json!([{"room": {"walls": "brick"}}]));
    assert!(!refinished.uses_template_shell());
    assert!(home::compile(&refinished, Some(&t)).shell.is_some());
}

#[test]
fn template_empty_reports_what_it_removed() {
    let t = template();
    let mut h = Home::sample();
    let n = h.count(&t);
    let out = apply(&mut h, json!([{"template": "empty"}]));
    assert!(out[0].0);
    assert!(out[0].1.contains(&format!("removed {n} sample pieces")), "{}", out[0].1);
    assert_eq!(h.count(&t), 0);
}

// ---- roofs --------------------------------------------------------------------

#[test]
fn arch_profile_passes_through_walls_and_peak() {
    for (h, peak, d) in [(7.0, 10.0, 10.0), (8.0, 9.0, 12.0), (6.5, 14.0, 8.0)] {
        let y = |z| Roof::Arch.y(h, peak, d, z);
        assert!((y(0.0) - h).abs() < 1e-3, "left wall {}", y(0.0));
        assert!((y(d) - h).abs() < 1e-3, "right wall {}", y(d));
        assert!((y(d / 2.0) - peak).abs() < 1e-3, "peak {}", y(d / 2.0));
        let mut prev = y(0.0);
        for i in 1..=50 {
            let v = y(d * 0.5 * i as f32 / 50.0);
            assert!(v + 1e-4 >= prev, "rises to the middle");
            assert!(v.is_finite());
            prev = v;
        }
    }
}

#[test]
fn gable_and_shed_profiles() {
    assert!((Roof::Gable.y(8.0, 12.0, 10.0, 5.0) - 12.0).abs() < 1e-4);
    assert!((Roof::Gable.y(8.0, 12.0, 10.0, 2.5) - 10.0).abs() < 1e-4);
    assert!((Roof::Shed.y(8.0, 12.0, 10.0, 0.0) - 12.0).abs() < 1e-4);
    assert!((Roof::Shed.y(8.0, 12.0, 10.0, 10.0) - 8.0).abs() < 1e-4);
    assert_eq!(Roof::Flat.y(8.0, 12.0, 10.0, 3.0), 8.0);
    // Outside the room the profile clamps instead of exploding.
    assert!(Roof::Arch.y(8.0, 10.0, 10.0, -5.0).is_finite());
    assert!(Roof::Arch.y(8.0, 10.0, 10.0, 50.0).is_finite());
    assert!(Roof::Arch.y(8.0, 10.0, 0.0, 0.0).is_finite());
}

#[test]
fn roof_words_parse() {
    for (w, r) in [
        ("arch", Roof::Arch),
        ("Arched", Roof::Arch),
        ("barrel", Roof::Arch),
        ("gable", Roof::Gable),
        ("a-frame", Roof::Gable),
        ("shed", Roof::Shed),
        ("lean-to", Roof::Shed),
        ("flat", Roof::Flat),
    ] {
        assert_eq!(Roof::parse(w), Some(r), "{w}");
    }
    assert_eq!(Roof::parse("dome"), None);
}

#[test]
fn room_op_roof_rules() {
    let mut h = Home::empty("R");
    let out = apply(&mut h, json!([{"room": {"size": [16, 10, 7], "roof": "arch", "peak": 10}}]));
    assert!(out[0].0, "{out:?}");
    assert_eq!(h.room.roof_kind(), Roof::Arch);
    assert_eq!(h.room.peak(), 10.0);
    assert!(out[0].1.contains("roof=arch peak=10"), "{}", out[0].1);

    // A peak on a flat room implies a gable.
    let mut g = Home::empty("G");
    apply(&mut g, json!([{"room": {"peak": 11}}]));
    assert_eq!(g.room.roof_kind(), Roof::Gable);
    // A roof without a peak gets a sensible one.
    let mut a = Home::empty("A");
    apply(&mut a, json!([{"room": {"roof": "arch"}}]));
    assert!(a.room.peak() > a.room.h);
    // Peaks below the walls clamp to the walls; absurd peaks clamp too.
    let mut c = Home::empty("C");
    apply(&mut c, json!([{"room": {"roof": "gable", "peak": 2}}]));
    assert!(c.room.peak() >= c.room.h);
    apply(&mut c, json!([{"room": {"peak": 500}}]));
    assert!(c.room.peak() <= c.room.h + 14.0);
    // Unknown shapes are reported, not guessed.
    let out = apply(&mut c, json!([{"room": {"roof": "dome"}}]));
    assert!(!out[0].0 && out[0].1.contains("unknown roof"));
}

#[test]
fn ceiling_lights_follow_the_roof() {
    let mut h = Home::empty("R");
    apply(
        &mut h,
        json!([{"room": {"size": [16, 10, 7], "roof": "arch", "peak": 10}}, {"add": {"kind": "light.ceiling", "id": "pend", "at": [8, 5]}}]),
    );
    let y = h.item("pend").unwrap().pos[1];
    assert!((y - 10.0).abs() < 1e-3, "pendant hangs from the peak, got {y}");
    apply(&mut h, json!([{"room": {"roof": "flat"}}]));
    assert!((h.item("pend").unwrap().pos[1] - 7.0).abs() < 1e-3);
}

#[test]
fn material_words_resolve_authored_first_then_the_library() {
    use crate::prefabs::{material_named, Mat};
    assert!(matches!(material_named("Oak"), Some(Mat::Named("Oak Floor", _))), "the sample home's own oak wins");
    assert!(matches!(material_named("rusted steel"), Some(Mat::Named("rusted metal", _))));
    assert!(matches!(material_named("tile"), Some(Mat::Named("subway tile", _))));
    assert!(material_named("unobtainium").is_none());
    // Every library name is reachable through the same door the agent uses.
    for name in crate::materials::names() {
        assert!(matches!(material_named(name), Some(Mat::Named(n, _)) if n == name), "{name}");
    }
}

#[test]
fn soft_furnishings_are_dyed_cloth() {
    use crate::prefabs::Mat;
    let tinted = |kind: &str, material: Option<&str>| {
        let pf = prefabs::build(kind, &Params { color: Some("#2b4c7e"), material, ..Default::default() });
        pf.parts.iter().map(|p| p.mat.clone()).collect::<Vec<_>>()
    };
    assert!(tinted("sofa", None).iter().any(|m| matches!(m, Mat::Tinted("canvas", _))));
    assert!(tinted("armchair", None).iter().any(|m| matches!(m, Mat::Tinted("canvas", _))));
    assert!(tinted("rug", None).iter().any(|m| matches!(m, Mat::Tinted("wool", _))));
    // An explicit material still wins.
    assert!(tinted("sofa", Some("leather")).iter().all(|m| !matches!(m, Mat::Tinted("canvas", _))));
}

#[test]
fn colour_tints_paint_but_not_rust() {
    use crate::prefabs::Mat;
    let mats = |material: &str| {
        let pf = prefabs::build("box", &Params { material: Some(material), color: Some("#c0392b"), ..Default::default() });
        pf.parts.iter().map(|p| p.mat.clone()).collect::<Vec<_>>()
    };
    assert!(mats("painted metal").iter().any(|m| matches!(m, Mat::Tinted("painted metal", c) if c[0] > c[1])));
    assert!(mats("rusted metal").iter().all(|m| !matches!(m, Mat::Tinted(..))), "rust keeps its own colours");
    assert!(prefabs::catalog_text().contains("dirty fiberglass*"), "the catalog lists tintable materials");
}

#[test]
fn hero_cameras_see_what_they_were_locked_to() {
    for hero in crate::hero::HEROES {
        let eye = glam::Vec3::from_array(hero.eye);
        assert!((hero.camera().eye() - eye).length() < 1e-3, "{}", hero.name);
    }
}

#[test]
fn wall_panels_leave_a_hole_for_the_window() {
    let area = |p: &[([f32; 2], [f32; 2])]| p.iter().map(|(u, v)| (u[1] - u[0]) * (v[1] - v[0])).sum::<f32>();
    let solid = prefabs::wall_panels(10.0, 8.0, &[]);
    assert_eq!(solid, vec![([0.0, 10.0], [0.0, 8.0])]);
    let one = prefabs::wall_panels(10.0, 8.0, &[([2.0, 5.0], [3.0, 6.0])]);
    assert!((area(&one) - (80.0 - 9.0)).abs() < 1e-3);
    // No panel covers the middle of the hole.
    assert!(!one.iter().any(|(u, v)| u[0] < 3.5 && 3.5 < u[1] && v[0] < 4.5 && 4.5 < v[1]));
    // Two windows side by side, each with its own opening.
    let two = prefabs::wall_panels(10.0, 8.0, &[([1.0, 3.0], [3.0, 6.0]), ([6.0, 9.0], [2.0, 7.0])]);
    assert!((area(&two) - (80.0 - 6.0 - 15.0)).abs() < 1e-3);
}

#[test]
fn window_cuts_the_flat_wall_it_hangs_on() {
    let mut h = Home::empty("R");
    apply(&mut h, json!([{"room": {"size": [16, 10, 8]}}, {"add": {"kind": "window", "id": "w", "wall": "back", "at": [6, 4.5]}}]));
    let compiled = crate::home::compile(&h, None);
    let shell = compiled.shell.as_ref().expect("shell");
    let hit = shell.iter().flat_map(|p| p.vertices.chunks(4)).any(|q| {
        let lo = q.iter().fold([f32::MAX; 3], |a, v| [a[0].min(v.pos[0]), a[1].min(v.pos[1]), a[2].min(v.pos[2])]);
        let hi = q.iter().fold([f32::MIN; 3], |a, v| [a[0].max(v.pos[0]), a[1].max(v.pos[1]), a[2].max(v.pos[2])]);
        lo[2].abs() < 1e-3 && hi[2].abs() < 1e-3 && lo[0] < 6.0 && 6.0 < hi[0] && lo[1] < 4.5 && 4.5 < hi[1]
    });
    assert!(!hit, "no back wall face may cross the window");
}

#[test]
fn gable_panels_follow_the_roof_and_leave_the_opening() {
    let roof = |z: f32| 8.0 + (5.0 - (z - 5.0).abs()) * 0.6;
    let panels = prefabs::gable_panels(&[0.0, 5.0, 10.0], roof, &[([3.0, 6.0], [3.0, 6.0])]);
    assert!(
        !panels.iter().any(|p| p.z[0] < 4.5 && 4.5 < p.z[1] && p.bottom < 4.5 && 4.5 < p.top[0].max(p.top[1])),
        "nothing crosses the opening"
    );
    // Above the opening the wall still reaches the sloping roof.
    let above = panels.iter().find(|p| p.z[0] <= 4.5 && 4.5 <= p.z[1] && p.bottom >= 5.9).expect("panel over the window");
    assert!((above.top[0] - roof(above.z[0])).abs() < 1e-3 && (above.top[1] - roof(above.z[1])).abs() < 1e-3);
    // With no openings the columns are the roof's own.
    assert_eq!(prefabs::gable_panels(&[0.0, 5.0, 10.0], roof, &[]).len(), 2);
}

#[test]
fn gable_panels_stay_under_a_roof_that_cuts_the_opening() {
    // The roof rises from 8 to 11 ft across z 0..5 and the opening's head (9 ft) meets it.
    let roof = |z: f32| 8.0 + (5.0 - (z - 5.0).abs()) * 0.6;
    let panels = prefabs::gable_panels(&[0.0, 5.0, 10.0], roof, &[([0.5, 4.5], [4.0, 9.0])]);
    for p in &panels {
        for (k, z) in p.z.iter().enumerate() {
            assert!(p.top[k] <= roof(*z) + 1e-3, "{p:?}");
        }
    }
    // Above the head, where the roof is higher, the wall is still there.
    assert!(panels.iter().any(|p| p.z[0] < 4.0 && 4.0 < p.z[1] && p.bottom >= 8.9));
}

#[test]
fn rugs_treat_an_unknown_material_as_no_material() {
    use crate::prefabs::Mat;
    let pf = prefabs::build("rug", &Params { color: Some("#2b4c7e"), material: Some("unobtainium"), ..Default::default() });
    assert!(pf.parts.iter().any(|p| matches!(p.mat, Mat::Tinted("wool", _))));
}

#[test]
fn window_cuts_a_gable_end() {
    let mut h = Home::empty("R");
    apply(
        &mut h,
        json!([{"room": {"size": [16, 10, 8], "roof": "gable", "peak": 11}}, {"add": {"kind": "window", "id": "w", "wall": "left", "at": [5, 4.5]}}]),
    );
    let compiled = crate::home::compile(&h, None);
    let shell = compiled.shell.as_ref().expect("shell");
    let hit = shell.iter().flat_map(|p| p.vertices.chunks(4)).any(|q| {
        let lo = q.iter().fold([f32::MAX; 3], |a, v| [a[0].min(v.pos[0]), a[1].min(v.pos[1]), a[2].min(v.pos[2])]);
        let hi = q.iter().fold([f32::MIN; 3], |a, v| [a[0].max(v.pos[0]), a[1].max(v.pos[1]), a[2].max(v.pos[2])]);
        lo[0].abs() < 1e-3 && hi[0].abs() < 1e-3 && lo[2] < 5.0 && 5.0 < hi[2] && lo[1] < 4.5 && 4.5 < hi[1]
    });
    assert!(!hit, "no left wall face may cross the window");
}

#[test]
fn arched_shell_reaches_the_peak() {
    let mut h = Home::empty("R");
    apply(&mut h, json!([{"room": {"size": [16, 10, 7], "roof": "arch", "peak": 10}}]));
    let parts = prefabs::room_shell(&h.room, &[]);
    let max_y = parts.iter().flat_map(|p| p.vertices.iter()).map(|v| v.pos[1]).fold(f32::MIN, f32::max);
    assert!((max_y - 10.18).abs() < 0.05, "max y {max_y}");
    for p in &parts {
        assert_eq!(p.indices.len() % 3, 0);
        assert!(p.indices.iter().all(|&i| (i as usize) < p.vertices.len()));
        assert!(p.vertices.iter().all(|v| v.pos.iter().chain(v.normal.iter()).all(|x| x.is_finite())));
    }
}

// ---- prefabs ------------------------------------------------------------------

// Home Assistant kinds must remain distinct when a caller supplies screen inches.
#[test]
fn home_assistant_prefabs_keep_geometry_and_mounts() {
    for (kind, mount) in [
        ("thermostat", crate::scene_meta::Mount::WallZ),
        ("lock", crate::scene_meta::Mount::WallZ),
        ("plug", crate::scene_meta::Mount::Floor),
        ("sensor", crate::scene_meta::Mount::Floor),
    ] {
        let prefab = prefabs::build(kind, &Params { inches: Some(32.0), ..Default::default() });
        assert_eq!(prefab.mount, mount, "{kind}");
        assert!(!prefab.parts.is_empty(), "{kind} has geometry");
    }
}

#[test]
fn every_kind_builds_valid_geometry_with_odd_params() {
    let sizes = [None, Some([0.0, 0.0, 0.0]), Some([-3.0, 2.0, -1.0]), Some([0.05, 0.05, 0.05]), Some([60.0, 16.0, 60.0])];
    for k in prefabs::CATALOG {
        for size in sizes {
            for inches in [None, Some(0.0), Some(-10.0), Some(98.0)] {
                for (color, material) in
                    [(None, None), (Some("navy"), None), (Some("#zzzzzz"), Some("unobtainium")), (None, Some("walnut"))]
                {
                    let pf = prefabs::build(k.kind, &Params { size, color, material, inches, ..Default::default() });
                    assert!(!pf.parts.is_empty(), "{} has no geometry", k.kind);
                    for p in &pf.parts {
                        assert_eq!(p.indices.len() % 3, 0, "{}", k.kind);
                        assert!(p.indices.iter().all(|&i| (i as usize) < p.vertices.len()), "{} index out of range", k.kind);
                        assert!(
                            p.vertices.iter().all(|v| v.pos.iter().all(|x| x.is_finite())),
                            "{} non-finite {size:?} {inches:?}",
                            k.kind
                        );
                    }
                    let (lo, hi) = prefabs::bounds(&pf.parts);
                    assert!(lo.is_finite() && hi.is_finite() && hi.cmpge(lo).all(), "{} bounds", k.kind);
                }
            }
        }
    }
}

#[test]
fn unknown_kinds_fall_back_to_a_box() {
    let pf = prefabs::build("rocket", &Params { size: None, color: None, material: None, inches: None, ..Default::default() });
    assert!(!pf.parts.is_empty());
    assert!(prefabs::info("rocket").is_none());
}

#[test]
fn loft_is_a_raised_surface_with_a_ladder() {
    let pf =
        prefabs::build("loft", &Params { size: Some([3.7, 6.5, 10.0]), color: None, material: None, inches: None, ..Default::default() });
    assert_eq!(pf.surface, Some(6.5));
    assert_eq!(pf.mount, Mount::Floor);
    let (lo, hi) = prefabs::bounds(&pf.parts);
    assert!(hi.x > 3.7 / 2.0 + 0.5, "ladder reaches out from the deck: {hi:?}");
    assert!(hi.y > 6.5 + 1.0, "guard rail above the deck: {hi:?}");
    assert!(lo.y >= -1e-3);
}

#[test]
fn lofts_open_toward_the_room() {
    let mut h = Home::empty("R");
    apply(
        &mut h,
        json!([{"room": {"size": [16, 10, 8]}}, {"add": {"kind": "loft", "id": "right", "at": [14, 5]}}, {"add": {"kind": "loft", "id": "left", "at": [2, 5]}}, {"add": {"kind": "loft", "id": "set", "at": [14, 5], "yaw": 0}}]),
    );
    assert_eq!(h.item("right").unwrap().yaw, 180.0);
    assert_eq!(h.item("left").unwrap().yaw, 0.0);
    assert_eq!(h.item("set").unwrap().yaw, 0.0, "an explicit yaw wins");
}

fn shape(x: i32, y: i32, w_px: i32, h_px: i32, diag_in: f32, primary: bool) -> prefabs::DisplayShape {
    let aspect = w_px as f32 / h_px as f32;
    let h = diag_in / (1.0 + aspect * aspect).sqrt() / 12.0;
    prefabs::DisplayShape { w_ft: h * aspect, h_ft: h, x, y, w_px, h_px, primary }
}

#[test]
fn monitors_arrange_like_windows() {
    // The developer's desk: 27 left, 31.5 primary, 24 right, 24 above.
    let d = vec![
        shape(-1920, 0, 1920, 1080, 27.0, false),
        shape(0, 0, 2560, 1440, 31.5, true),
        shape(438, -1080, 1920, 1080, 24.0, false),
        shape(2560, 0, 1920, 1080, 23.8, false),
    ];
    let s = prefabs::arrange(&d);
    assert_eq!(s.len(), 4);
    let by = |i: usize| s.iter().find(|p| p.index == i).unwrap();
    let (left, main, top, right) = (by(0), by(1), by(2), by(3));
    assert!(left.center.x < main.center.x && main.center.x < right.center.x, "left to right");
    assert!(top.stacked && top.center.y > main.center.y + main.h / 2.0, "top monitor sits above the primary");
    assert!((top.center.x - main.center.x).abs() < 0.5, "and roughly centred over it");
    assert!(left.yaw > 0.1 && right.yaw < -0.1, "side screens turn toward the chair");
    assert!(left.center.z > main.center.z && right.center.z > main.center.z, "and come forward");
    // Physical sizes survive.
    assert!((main.w - d[1].w_ft).abs() < 1e-4 && (top.h - d[2].h_ft).abs() < 1e-4);
    // Screens never intersect in the row.
    let q = |p: &prefabs::PlacedScreen| glam::Quat::from_rotation_y(p.yaw);
    let main_right = main.center + q(main) * glam::Vec3::new(main.w / 2.0, 0.0, 0.0);
    let right_left = right.center + q(right) * glam::Vec3::new(-right.w / 2.0, 0.0, 0.0);
    assert!(right_left.x >= main_right.x - 1e-3);
    // Bottoms of the row line up on stands.
    assert!(((left.center.y - left.h / 2.0) - (main.center.y - main.h / 2.0)).abs() < 1e-3);
}

#[test]
fn monitor_arrangements_handle_edge_cases() {
    // Nothing detected: one default screen.
    assert_eq!(prefabs::arrange(&[]).len(), 1);
    // A single portrait monitor.
    let one = prefabs::arrange(&[shape(0, 0, 1080, 1920, 27.0, true)]);
    assert!(one[0].h > one[0].w);
    // No primary flagged: the largest anchors the row.
    let s = prefabs::arrange(&[shape(0, 0, 1920, 1080, 24.0, false), shape(1920, 0, 3840, 2160, 32.0, false)]);
    assert_eq!(s.len(), 2);
    assert!(s.iter().all(|p| p.center.is_finite()));
    // Five across.
    let row: Vec<_> = (0..5).map(|i| shape(i * 1920, 0, 1920, 1080, 24.0, i == 2)).collect();
    let s = prefabs::arrange(&row);
    assert_eq!(s.len(), 5);
    let xs: Vec<f32> = (0..5).map(|i| s.iter().find(|p| p.index == i).unwrap().center.x).collect();
    assert!(xs.windows(2).all(|w| w[0] < w[1]), "{xs:?}");
    // Below the primary (a laptop under a monitor) stays above the desk.
    let s = prefabs::arrange(&[shape(0, 0, 2560, 1440, 27.0, true), shape(320, 1440, 1920, 1200, 14.0, false)]);
    let low = s.iter().find(|p| p.index == 1).unwrap();
    assert!(low.center.y - low.h / 2.0 >= 0.0);
    // The geometry builds with live screens for every monitor.
    prefabs::set_displays(row);
    let pf = prefabs::build("monitors.live", &Params { size: None, color: None, material: None, inches: None, ..Default::default() });
    let live = pf.parts.iter().filter(|p| matches!(p.mat, prefabs::Mat::Live(_))).count();
    assert_eq!(live, 5);
    assert!(pf.screen);
    prefabs::set_displays(Vec::new());
}

#[test]
fn colours_parse() {
    assert!(prefabs::parse_color("#ff8800").is_some());
    assert!(prefabs::parse_color("ff8800").is_some());
    assert!(prefabs::parse_color("Navy").is_some());
    assert!(prefabs::parse_color(" sage ").is_some());
    for bad in ["", "#ff88", "#gggggg", "blurple", "#ff88001"] {
        assert!(prefabs::parse_color(bad).is_none(), "{bad}");
    }
    let c = prefabs::parse_color("#ffffff").unwrap();
    assert!(c.iter().all(|v| (*v - 1.0).abs() < 1e-3));
}

// ---- ops robustness -----------------------------------------------------------

#[test]
fn malformed_ops_fail_softly() {
    let mut h = Home::empty("R");
    let out = apply(
        &mut h,
        json!([
            "not an object",
            {},
            {"add": {"kind": "bed.queen"}},
            {"add": {"at": [1, 1]}},
            {"add": {"kind": "rocket", "at": [1, 1]}},
            {"add": {"kind": "bed.queen", "at": [1]}},
            {"move": {"id": "ghost", "at": [1, 1]}},
            {"move": {"id": "ghost"}},
            {"rotate": {"id": "ghost", "yaw": 90}},
            {"rotate": {"id": "ghost"}},
            {"set": {"id": "ghost", "color": "red"}},
            {"remove": "ghost"},
            {"remove": 42},
            {"light": {}},
            {"scene": 7},
            {"template": "castle"},
            {"teleport": {"id": "bed"}},
            {"room": {"size": [1, 2]}}
        ]),
    );
    assert_eq!(out.len(), 18);
    assert!(out[..17].iter().all(|o| !o.0), "{out:?}");
    // A malformed size is ignored rather than corrupting the room.
    assert!(out[17].0);
    assert_eq!((h.room.w, h.room.d, h.room.h), (14.0, 12.0, 8.0));
    assert!(h.items.is_empty());
}

#[test]
fn sizes_clamp_to_sane_rooms() {
    let mut h = Home::empty("R");
    apply(&mut h, json!([{"room": {"size": [1000, -5, 0]}}]));
    assert_eq!(h.room.w, 60.0);
    assert_eq!(h.room.d, 6.0);
    assert_eq!(h.room.h, 6.0);
}

#[test]
fn ids_never_collide() {
    let t = template();
    let mut h = Home::sample();
    let out = apply(
        &mut h,
        json!([{"add": {"kind": "bed.queen", "at": [3, 3]}}, {"add": {"kind": "bed.queen", "at": [3, 7]}}, {"add": {"kind": "desk", "at": [8, 8], "id": "desk"}}]),
    );
    assert!(out[0].0 && out[1].0);
    assert!(!out[2].0 && out[2].1.contains("exists"), "template ids are taken: {out:?}");
    let ids: Vec<&str> = h.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    assert!(ids.iter().all(|id| t.index(id).is_none()), "{ids:?}");
}

#[test]
fn set_colour_then_material_last_wins() {
    let mut h = Home::empty("R");
    apply(
        &mut h,
        json!([{"add": {"kind": "bed.queen", "id": "bed", "at": [5, 5], "material": "fur"}}, {"set": {"id": "bed", "color": "navy"}}]),
    );
    let b = h.item("bed").unwrap();
    assert_eq!(b.color.as_deref(), Some("navy"));
    assert!(b.material.is_none());
    apply(&mut h, json!([{"set": {"id": "bed", "material": "linen"}}]));
    let b = h.item("bed").unwrap();
    assert_eq!(b.material.as_deref(), Some("linen"));
    assert!(b.color.is_none());
}

#[test]
fn removing_a_sample_piece_hides_it() {
    let t = template();
    let mut h = Home::sample();
    let n = h.count(&t);
    let out = apply(&mut h, json!([{"remove": "plant"}]));
    assert!(out[0].0);
    assert!(h.hidden.contains("plant"));
    assert_eq!(h.count(&t), n - 1);
    assert!(home::compile(&h, Some(&t)).meta.index("plant").is_none());
}

#[test]
fn summary_mentions_roof_and_every_piece() {
    let t = template();
    let mut h = Home::sample();
    apply(&mut h, json!([{"room": {"size": [16, 10, 7], "roof": "arch", "peak": 10}}]));
    let c = home::compile(&h, Some(&t));
    let s = home::summary(&h, &c.meta, &[], true);
    assert!(s.contains("roof=arch peak=10"));
    assert!(s.contains("template=garden_studio"));
    for e in &c.meta.entities {
        assert!(s.contains(&format!("{} {}", e.name, e.kind)), "missing {}", e.name);
    }
}

#[test]
fn home_json_round_trips() {
    let mut h = Home::sample();
    apply(
        &mut h,
        json!([{"room": {"size": [16, 10, 7], "roof": "arch", "peak": 10}}, {"add": {"kind": "loft", "id": "loft", "at": [14, 5]}}]),
    );
    h.placed.insert("bed".into(), crate::layout::SavedPlacement { pos: [1.0, 0.0, 2.0], yaw: 0.5 });
    let text = serde_json::to_string(&h).unwrap();
    let back: Home = serde_json::from_str(&text).unwrap();
    assert_eq!(back, h);
    // Older files without the new fields still load.
    let old = r#"{"version":1,"name":"Old","room":{"w":12,"d":10,"h":8},"items":[]}"#;
    let o: Home = serde_json::from_str(old).unwrap();
    assert_eq!(o.room.roof_kind(), Roof::Flat);
    assert!(o.placed.is_empty());
}

#[test]
fn labels_stop_shouting() {
    use crate::ui::sentence_case;
    assert_eq!(sentence_case("SCENES · 1–5, [ ]"), "Scenes · 1–5, [ ]");
    assert_eq!(sentence_case("HUE SOURCE LIGHT"), "Hue source light");
    assert_eq!(sentence_case("TV BIAS"), "TV bias");
    assert_eq!(sentence_case("FURNITURE  ·  drag in the room"), "Furniture  ·  drag in the room");
    assert_eq!(sentence_case("CONNECTED (WINDOWS)"), "Connected (Windows)");
    assert_eq!(sentence_case("Already fine"), "Already fine");
    assert_eq!(sentence_case(""), "");
}

#[test]
fn batch_labels_read_like_sentences() {
    use crate::home::OpOutcome;
    let o = |ok: bool, t: &str| OpOutcome { ok, text: t.into() };
    let s = crate::studio::summarize_batch(&[
        o(true, "room 16x10x7 walls=foil floor=oak roof=arch peak=10"),
        o(true, "added loft (loft 3.7x6.5x10)"),
    ]);
    assert_eq!(s, "Agent: reshaped the room and added loft");
    let s = crate::studio::summarize_batch(&[
        o(true, "added bed (bed.queen 5x2x7)"),
        o(true, "added bed2 (bed.queen 5x2x7)"),
        o(true, "moved desk"),
        o(true, "light lamp"),
        o(false, "unknown kind rocket"),
    ]);
    assert!(s.starts_with("Agent: added bed, added bed2 and 2 more"), "{s}");
    assert_eq!(crate::studio::summarize_batch(&[o(false, "nope")]), "Agent edit (nothing applied)");
    assert!(!s.contains('\u{2014}'), "no em dashes in UI copy");
}

#[test]
fn instructions_carry_the_skill_and_the_current_home() {
    let home = "house rooms: Studio (open)\nroom 16x10x7 walls=foil\n";
    let text = crate::agent::instructions(home);
    assert!(text.contains("# Twinhaus builder"), "the skill goes out once");
    assert!(text.contains("## Current home"));
    assert!(text.contains("room 16x10x7 walls=foil"));
    assert!(!text.contains('\u{2014}'), "no em dashes in agent text");
    assert_eq!(crate::agent::instructions("  \n"), crate::agent::SKILL, "an empty summary still carries the skill");
}

#[test]
fn daylight_follows_the_clock() {
    use crate::daylight::{at, sun_times};
    let (rise, set) = sun_times(172);
    assert!(rise < 6.5 && set > 19.0, "long summer days: {rise} {set}");
    let (rise_w, set_w) = sun_times(355);
    assert!(rise_w > rise && set_w < set, "short winter days");
    let noon = at(13.0, 172);
    let night = at(2.0, 172);
    let dusk = at(set - 0.3, 172);
    assert!(noon.sun_intensity > dusk.sun_intensity && dusk.sun_intensity > night.sun_intensity);
    assert!(noon.sun_dir.y > dusk.sun_dir.y, "the sun is higher at noon");
    assert!(dusk.sun_color[2] < noon.sun_color[2], "dusk is warmer");
    assert!(night.sun_color[2] > night.sun_color[0], "moonlight is cool");
    let morning = at(rise + 1.5, 172);
    assert!(morning.sun_dir.x < 0.0 && at(set - 1.5, 172).sun_dir.x > 0.0, "east to west");
    for h in 0..96 {
        let d = at(h as f32 * 0.25, (h * 4) as u32 % 365 + 1);
        assert!(d.sun_dir.is_finite() && (d.sun_dir.length() - 1.0).abs() < 1e-3 && d.sun_dir.y > 0.0);
        assert!(d.sun_intensity >= 0.0 && d.sky.is_finite());
    }
}

// ---- house + history ----------------------------------------------------------

#[test]
fn history_records_collapses_and_coalesces() {
    let dir = temp_dir("hist");
    let mut hist = History::open_at(dir.clone());
    let mut house = House::with_room(Home::sample());
    let a = hist.record(&house, "Opened", "start");
    assert_eq!(hist.record(&house, "Nothing changed", "agent"), a, "identical states collapse");
    house.rooms[0].name = "Shed".into();
    let b = hist.record(&house, "Rearranged", "you");
    house.rooms[0].room.w = 18.0;
    let b2 = hist.record(&house, "Rearranged", "you");
    assert_eq!(b, b2, "hand edits within 90 s coalesce");
    assert_eq!(hist.load(b).unwrap().rooms[0].room.w, 18.0, "coalesced snapshot is the latest state");
    house.rooms[0].room.w = 20.0;
    let c = hist.record(&house, "Agent: resized", "agent");
    assert_ne!(c, b);
    assert_eq!(hist.revisions.iter().map(|r| r.id).collect::<Vec<_>>(), vec![a, b, c]);
    // A named version is always written, even with no change, and pinned.
    let named = hist.record(&house, "Before the loft", "named");
    assert_ne!(named, c);
    assert!(hist.revisions.last().unwrap().pinned);
    // Reopening reads the same index.
    let again = History::open_at(dir.clone());
    assert_eq!(again.revisions.len(), hist.revisions.len());
    assert_eq!(again.load(c).unwrap(), house);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn history_trims_but_keeps_pinned() {
    let dir = temp_dir("trim");
    let mut hist = History::open_at(dir.clone());
    let mut house = House::with_room(Home::empty("R"));
    hist.record(&house, "Opened", "start");
    let first = hist.record(&house, "Keep me", "named");
    for i in 0..170 {
        house.rooms[0].room.w = 6.0 + i as f32 * 0.1;
        hist.record(&house, format!("Agent edit {i}"), "agent");
    }
    assert!(hist.revisions.iter().any(|r| r.id == first && r.pinned));
    assert!(hist.load(first).is_some(), "pinned snapshot survives trimming");
    let unpinned = hist.revisions.iter().filter(|r| !r.pinned).count();
    assert!(unpinned <= 150, "{unpinned}");
    let on_disk = std::fs::read_dir(&dir).unwrap().count();
    assert!(on_disk <= 152, "old snapshots are deleted: {on_disk}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn house_files_import() {
    let dir = temp_dir("import");
    let mut house = House::with_room(Home::sample());
    house.rooms.push(Home::empty("Kitchen"));
    let hp = dir.join("house.json");
    std::fs::write(&hp, serde_json::to_string(&house).unwrap()).unwrap();
    assert_eq!(House::from_file(&hp).unwrap().rooms.len(), 2);
    let rp = dir.join("room.json");
    std::fs::write(&rp, serde_json::to_string(&Home::empty("Solo")).unwrap()).unwrap();
    assert_eq!(House::from_file(&rp).unwrap().rooms[0].name, "Solo");
    let bad = dir.join("bad.json");
    std::fs::write(&bad, "{\"hello\":1}").unwrap();
    assert!(House::from_file(&bad).is_err());
    std::fs::write(&bad, "not json at all").unwrap();
    assert!(House::from_file(&bad).is_err());
    std::fs::write(&bad, "{\"version\":2,\"name\":\"x\",\"rooms\":[]}").unwrap();
    assert!(House::from_file(&bad).is_err(), "a house needs a room");
    assert!(House::from_file(&dir.join("missing.json")).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn room_names_stay_unique() {
    let mut house = House::with_room(Home::empty("Kitchen"));
    assert_eq!(house.fresh_name("Kitchen"), "Kitchen 2");
    house.rooms.push(Home::empty("Kitchen 2"));
    assert_eq!(house.fresh_name("kitchen"), "Kitchen 3".replace("Kitchen", "kitchen"));
    assert_eq!(house.fresh_name("Bedroom"), "Bedroom");
    assert_eq!(house.find("  KITCHEN 2 "), Some(1));
}

#[test]
fn relative_times_read_naturally() {
    let now = 1_800_000_000;
    assert_eq!(crate::house::when(now - 5, now), "Just now");
    assert_eq!(crate::house::when(now - 600, now), "10 min ago");
    assert!(crate::house::when(now - 7200, now).contains("ago") || crate::house::when(now - 7200, now).contains(':'));
    assert!(!crate::house::when(now - 86_400 * 30, now).is_empty());
    assert_eq!(crate::house::when(now + 100, now), "Just now", "clock skew never shows negative times");
}

// ---- MCP dispatch ---------------------------------------------------------------

#[test]
fn mcp_dispatch_covers_the_protocol() {
    use futures::StreamExt;
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<crate::mcp::ToolCall>();
    // A stand-in app that answers tool calls.
    let app = std::thread::spawn(move || {
        futures::executor::block_on(async move {
            while let Some(call) = rx.next().await {
                let text = format!("ran {} with {}", call.name, call.args);
                let _ = call.reply.send(crate::mcp::ToolReply { text, is_error: call.name == "devices" });
            }
        })
    });
    let h = |m: Value| crate::mcp::handle(&m, &tx);
    let init = h(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}})).unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "twinhaus");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(h(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none(), "notifications get no reply");
    let list = h(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["home_read", "home_apply", "catalog", "devices"]);
    for t in list["result"]["tools"].as_array().unwrap() {
        let d = t["description"].as_str().unwrap();
        assert!(!d.contains('\u{2014}'), "no em dashes in tool docs");
    }
    let call = h(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "home_read", "arguments": {"plan": true}}}))
        .unwrap();
    assert_eq!(call["result"]["isError"], false);
    assert!(call["result"]["content"][0]["text"].as_str().unwrap().contains("ran home_read"));
    let err = h(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "devices"}})).unwrap();
    assert_eq!(err["result"]["isError"], true, "tool errors are results, not protocol errors");
    let unknown = h(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "format_c"}})).unwrap();
    assert_eq!(unknown["error"]["code"], -32602);
    let nomethod = h(json!({"jsonrpc": "2.0", "id": 6, "method": "prompts/list"})).unwrap();
    assert_eq!(nomethod["error"]["code"], -32601);
    assert_eq!(h(json!({"jsonrpc": "2.0", "id": "x", "method": "ping"})).unwrap()["id"], "x", "string ids echo back");
    drop(tx);
    app.join().unwrap();
}

#[test]
fn change_lines_read_like_words() {
    use crate::chat::humanize;
    assert_eq!(humanize("room 16x10x7 walls=foil floor=oak roof=arch peak=10"), "Room 16 × 10 ft, 7 ft walls, arched to 10 ft, foil walls");
    assert_eq!(humanize("added loft (loft 3.7x6.5x10)"), "Added loft");
    assert_eq!(humanize("added loft_strip (light.strip 3.5x0.15x0.15)"), "Added loft strip, an LED strip");
    assert_eq!(humanize("added bed2 (bed.queen 5.1x2.2x6.8)"), "Added bed2, a queen bed");
    assert_eq!(humanize("moved chair"), "Moved chair");
    assert_eq!(humanize("removed old_desk"), "Removed old desk");
    assert!(!humanize("room 1x2 junk").is_empty());
}

#[test]
fn replies_split_into_prose_and_code() {
    use crate::chat::parse_blocks;
    let b = parse_blocks(
        "Hello **there**.

```json
{\"a\": 1}
```
After.",
    );
    assert_eq!(b.len(), 3);
    assert_eq!(b[0], (None, "Hello there.".to_string()));
    assert_eq!(b[1], (Some("json".to_string()), "{\"a\": 1}".to_string()));
    assert_eq!(b[2].1, "After.");
    // Mid-stream: an open fence still renders as code.
    let b = parse_blocks(
        "Look:
```
let x",
    );
    assert_eq!(b.last().unwrap(), &(Some(String::new()), "let x".to_string()));
    assert!(parse_blocks("").is_empty());
    assert!(parse_blocks(
        "   
  "
    )
    .is_empty());
}

#[test]
fn palette_search_ranks_sensibly() {
    use crate::palette::score;
    assert!(score("sv", "Save this version") > score("sv", "Show walls overview"));
    assert!(score("hist", "History") > score("hist", "Go to Shelf station"));
    assert!(score("", "Anything").is_some());
    assert!(score("zzz", "History").is_none());
    assert!(score("NIGHT", "Daylight: night").is_some(), "case-insensitive");
    assert!(score("dl n", "Daylight: night").is_some(), "spaces ignored");
}

#[test]
fn house_view_arranges_rooms() {
    use crate::house_view::arrange;
    // No plan positions: a row with gaps, in order.
    let row = arrange(&[(None, 16.0, 10.0), (None, 12.0, 10.0), (None, 18.0, 14.0)]);
    assert_eq!(row[0].x, 0.0);
    assert!(row[1].x >= 16.0 && row[2].x >= row[1].x + 12.0);
    // Plan positions win; unplanned rooms go after the plan.
    let mixed = arrange(&[(Some([0.0, 0.0]), 12.0, 10.0), (Some([12.0, 0.0]), 10.0, 10.0), (None, 8.0, 8.0)]);
    assert_eq!(mixed[1].x, 12.0);
    assert!(mixed[2].x >= 22.0);
    // Negative plan coordinates clamp to the origin.
    assert!(arrange(&[(Some([-5.0, -3.0]), 10.0, 10.0)])[0].cmpge(glam::Vec3::ZERO).all());
    assert!(arrange(&[]).is_empty());
}

#[cfg(windows)]
#[test]
fn pdf_plans_render_to_images() {
    let _graphics = native_graphics_test_lock();
    let dir = temp_dir("pdf");
    let pages = crate::plans::pdf_pages(Path::new("tests/fixtures/two_rooms.pdf"), 2, 1000, &dir).expect("Windows renders the PDF");
    assert_eq!(pages.len(), 1);
    let again = crate::plans::pdf_pages(Path::new("tests/fixtures/two_rooms.pdf"), 2, 1000, &dir).expect("PDF resources can be reopened");
    assert_eq!(again.len(), 1);
    let img = image::open(&pages[0]).expect("a real PNG");
    assert_eq!(img.width(), 1000);
    assert!(img.height() > 700 && img.height() < 900, "keeps the page aspect: {}", img.height());
    // Something was drawn: not one flat colour.
    let rgb = img.to_rgb8();
    let first = rgb.get_pixel(0, 0);
    assert!(rgb.pixels().any(|p| p != first));
    // Junk is an error, not a crash.
    let junk = dir.join("junk.pdf");
    std::fs::write(&junk, b"not a pdf").unwrap();
    assert!(crate::plans::pdf_pages(&junk, 1, 500, &dir).is_err());
    assert!(crate::plans::pdf_pages(&dir.join("missing.pdf"), 1, 500, &dir).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn presets_build_cleanly() {
    let t = template();
    for (key, _) in crate::presets::PRESETS {
        let ops = crate::presets::ops(key).unwrap();
        let ops = ops.as_array().unwrap();
        assert!(ops[0].get("new_room").is_some(), "{key} starts a room");
        // Every in-room op succeeds on an empty room of the preset's size.
        let mut h = Home::empty("R");
        let mut first = ops[0]["new_room"].as_object().unwrap().clone();
        first.remove("name");
        let mut all = vec![json!({"room": first})];
        all.extend(ops[1..].iter().cloned());
        let (out, _) = home::apply(&mut h, &all, &t);
        let bad: Vec<&String> = out.iter().filter(|o| !o.ok).map(|o| &o.text).collect();
        assert!(bad.is_empty(), "{key}: {bad:?}");
        // Nothing lands outside the room.
        for it in &h.items {
            assert!(
                it.pos[0] >= 0.0 && it.pos[0] <= h.room.w && it.pos[2] >= 0.0 && it.pos[2] <= h.room.d,
                "{key}: {} at {:?}",
                it.id,
                it.pos
            );
        }
    }
    assert!(crate::presets::ops("castle").is_none());
}

// ---- pictures, custom objects, walls ---------------------------------------------

fn write_png(path: &Path, w: u32, h: u32) {
    image::RgbaImage::from_pixel(w, h, image::Rgba([180, 90, 60, 255])).save(path).unwrap();
}

#[test]
fn custom_objects_build_from_parts() {
    let parts = json!([
        {"box": {"at": [0, 1.5, 0], "size": [1.6, 0.2, 1.5], "color": "#1b1b1d"}},
        {"box": {"at": [0, 2.6, -0.6], "size": [1.2, 1.8, 0.1], "rot": [-10, 0, 0], "material": "mesh"}},
        {"cyl": {"at": [0, 0.2, 0], "r": 0.06, "h": 1.2}},
        {"cone": {"at": [0, 0, 0], "r": 0.9, "r2": 0.1, "h": 0.2}},
        {"rod": {"from": [0, 0.2, 0], "to": [0.9, 0.1, 0], "r": 0.04}},
        {"sphere": {"at": [0.9, 0.08, 0], "r": 0.08}},
        {"teleporter": {"at": [0, 0, 0]}},
        {"box": {"at": [1e9, -1e9, 0], "size": [-5, 1e9, 0]}},
        "junk"
    ]);
    let pf = prefabs::build("custom", &Params { parts: Some(&parts), ..Default::default() });
    let (lo, hi) = prefabs::bounds(&pf.parts);
    assert!(lo.is_finite() && hi.is_finite());
    assert!(hi.y > 3.0 && hi.y <= 30.0, "tall enough, clamped: {hi:?}");
    for p in &pf.parts {
        assert!(p.indices.iter().all(|&i| (i as usize) < p.vertices.len()));
        assert!(p.vertices.iter().all(|v| v.pos.iter().chain(v.normal.iter()).all(|x| x.is_finite())));
    }
    // No usable parts still shows something.
    let empty = prefabs::build("custom", &Params { parts: Some(&json!([])), ..Default::default() });
    assert!(!empty.parts.is_empty());
    // Hundreds of parts are capped.
    let many: Vec<Value> = (0..500).map(|i| json!({"box": {"at": [i as f32 * 0.01, 0, 0], "size": [0.1, 0.1, 0.1]}})).collect();
    let big = prefabs::build("custom", &Params { parts: Some(&json!(many)), ..Default::default() });
    let capped = prefabs::build("custom", &Params { parts: Some(&json!(many[..prefabs::MAX_PARTS])), ..Default::default() });
    let tris = |pf: &prefabs::Prefab| pf.parts.iter().map(|p| p.indices.len()).sum::<usize>();
    assert_eq!(tris(&big), tris(&capped), "parts past the cap are ignored");
    // The agent needs to give parts.
    let mut h = Home::empty("R");
    let out = apply(
        &mut h,
        json!([{"add": {"kind": "custom", "at": [3, 3]}}, {"add": {"kind": "custom", "at": [3, 3], "parts": [{"box": {"size": [1, 1, 1]}}]}}]),
    );
    assert!(!out[0].0 && out[1].0, "{out:?}");
    assert!(h.items[0].parts.is_some());
}

#[test]
fn pictures_keep_their_shape() {
    let dir = temp_dir("pics");
    let wide = dir.join("wide.png");
    let tall = dir.join("tall.png");
    write_png(&wide, 400, 200);
    write_png(&tall, 300, 600);
    let w = home::picture_size("art", wide.to_str().unwrap()).unwrap();
    assert!((w[0] / w[1] - 2.0).abs() < 0.01);
    let t = home::picture_size("poster", tall.to_str().unwrap()).unwrap();
    assert!((t[1] / t[0] - 2.0).abs() < 0.01 && (t[1] - 3.0).abs() < 1e-3);
    assert!(home::picture_size("bed.queen", wide.to_str().unwrap()).is_none());
    let mut h = Home::empty("R");
    let out = apply(
        &mut h,
        json!([
            {"add": {"kind": "art", "id": "a", "wall": "back", "at": [5, 5], "image": wide.to_str().unwrap()}},
            {"add": {"kind": "poster", "id": "b", "wall": "left", "at": [5, 5], "image": "C:/nope/missing.png"}},
            {"set": {"id": "a", "image": tall.to_str().unwrap()}}
        ]),
    );
    assert!(out[0].0 && !out[1].0 && out[2].0, "{out:?}");
    let a = h.item("a").unwrap();
    assert_eq!(a.image.as_deref(), tall.to_str());
    assert!(a.size.unwrap()[1] > a.size.unwrap()[0], "resized to the new picture");
    // The picture becomes the canvas material.
    let pf = prefabs::build("art", &Params { image: a.image.as_deref(), ..Default::default() });
    assert!(pf.parts.iter().any(|p| matches!(&p.mat, prefabs::Mat::Picture(k) if k.ends_with("tall.png"))));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn wall_pieces_change_walls() {
    let mut h = Home::empty("R");
    apply(
        &mut h,
        json!([{"room": {"size": [16, 10, 8]}}, {"add": {"kind": "tv", "id": "tv", "wall": "back", "at": [8, 4.5]}}, {"add": {"kind": "rug", "id": "rug", "at": [5, 5]}}]),
    );
    let out = apply(&mut h, json!([{"move": {"id": "tv", "wall": "left", "at": [5, 4.6]}}]));
    assert!(out[0].0, "{out:?}");
    let tv = h.item("tv").unwrap();
    assert_eq!(tv.wall.as_deref(), Some("left"));
    assert!(tv.pos[0] < 0.1 && (tv.pos[2] - 5.0).abs() < 1e-3);
    let c = home::compile(&h, None);
    assert_eq!(c.meta.entities[c.meta.index("tv").unwrap()].mount, Mount::WallX);
    let out = apply(
        &mut h,
        json!([{"move": {"id": "tv", "wall": "right"}}, {"move": {"id": "rug", "wall": "left"}}, {"move": {"id": "tv", "wall": "ceiling"}}]),
    );
    assert!(out[0].0 && !out[1].0 && !out[2].0, "{out:?}");
    assert!(h.item("tv").unwrap().pos[0] > 15.9);
}

// ---- floor plan import into rooms -------------------------------------------------

#[test]
fn floor_plans_become_rooms() {
    let t = template();
    let dir = Path::new("tests/fixtures/plans");
    let mut imported = 0;
    for name in [
        "apt_2br_inches.dxf",
        "plan_mm_lines.dxf",
        "plan_rotated_arc.dxf",
        "plan_no_insunits.dxf",
        "gaps.dxf",
        "dup_walls.dxf",
        "huge_coords.dxf",
        "plan_transforms.svg",
        "plan_scaled.svg",
        "plan_unitless.svg",
        "house_2storey.ifc",
        "roomplan_bedroom.json",
        "roomplan_structure.json",
        "rooms.geojson",
        "room_list.json",
        "cottage.sh3d",
        "truncated.dxf",
    ] {
        let plan = match crate::floorplan::import(&dir.join(name)) {
            Ok(p) => p,
            Err(e) => panic!("{name}: {e}"),
        };
        let boxes = crate::floorplan::to_room_boxes(&plan);
        assert!(!boxes.is_empty(), "{name}: no rooms");
        let ops = crate::plans::plan_ops(&boxes);
        // Every room's ops apply cleanly to a fresh room.
        let mut current: Option<Home> = None;
        let mut rooms = 0;
        for op in &ops {
            if let Some(nr) = op.get("new_room") {
                let mut obj = nr.as_object().unwrap().clone();
                obj.remove("name");
                let mut h = Home::empty("R");
                let (out, _) = home::apply(&mut h, &[json!({"room": obj})], &t);
                assert!(out[0].ok, "{name}: {}", out[0].text);
                assert!(h.origin.is_some(), "{name}: rooms keep their plan position");
                current = Some(h);
                rooms += 1;
            } else if let Some(h) = current.as_mut() {
                let (out, _) = home::apply(h, std::slice::from_ref(op), &t);
                assert!(out[0].ok, "{name}: {} for {op}", out[0].text);
            }
        }
        assert_eq!(rooms, boxes.len(), "{name}");
        imported += 1;
    }
    assert_eq!(imported, 17);
    // The two-bedroom DXF has its bedrooms, doors and windows.
    let plan = crate::floorplan::import(&dir.join("apt_2br_inches.dxf")).unwrap();
    let boxes = crate::floorplan::to_room_boxes(&plan);
    assert!(
        boxes.iter().filter(|b| b.name.to_lowercase().contains("bed")).count() >= 2,
        "{:?}",
        boxes.iter().map(|b| &b.name).collect::<Vec<_>>()
    );
    assert!(boxes.iter().map(|b| b.doors.len()).sum::<usize>() >= 2);
    // A scanned bedroom brings its furniture.
    let scan = crate::floorplan::to_room_boxes(&crate::floorplan::import(&dir.join("roomplan_bedroom.json")).unwrap());
    let ops = crate::plans::plan_ops(&scan);
    assert!(ops.iter().any(|o| o["add"]["kind"] == "bed.queen"), "the bed comes in");
    // Things that aren't plans get a clear answer.
    for name in ["junk.dxf", "empty.dxf", "no_geometry.svg", "house.dwg", "scan.usdz", "plan.png", "plan.pdf"] {
        let e = crate::floorplan::import(&dir.join(name)).expect_err(name).to_string();
        assert!(!e.is_empty() && !e.contains('\u{2014}'), "{name}: {e}");
    }
}

#[test]
fn room_walls_take_a_hex_colour() {
    let mut h = Home::empty("R");
    apply(&mut h, json!([{"room": {"size": [12, 10, 8], "walls": "#2f3f3a"}}]));
    let want = prefabs::parse_color("#2f3f3a").unwrap();
    let parts = prefabs::room_shell(&h.room, &[]);
    assert!(parts.iter().any(|p| matches!(p.mat, prefabs::Mat::Flat { color, .. } if color == want)));
}

#[test]
fn whites_are_named_in_plain_words() {
    use crate::panels::white_name;
    assert_eq!(white_name(153), "cool white");
    assert_eq!(white_name(366), "warm white");
    assert_eq!(white_name(500), "candle white");
}

#[test]
fn every_icon_draws() {
    use gpui::AssetSource as _;
    for name in ["undo", "redo", "down", "up", "right", "move", "turn", "edit", "add", "remove", "close", "check", "room"] {
        let svg = crate::icons::AppAssets.load(&format!("twinhaus/{name}.svg")).unwrap();
        assert!(svg.is_some_and(|b| b.starts_with(b"<svg")), "{name}");
    }
}

/// Public pages stay in plain words. Locks really do unlock, so that one is allowed.
#[test]
fn public_pages_read_like_a_person_wrote_them() {
    let pages = [
        include_str!("../README.md"),
        include_str!("../CHANGELOG.md"),
        include_str!("../site/index.html"),
        include_str!("../docs/home-assistant.md"),
        include_str!("../docs/hey-twin.md"),
        include_str!("../docs/user-guide.md"),
    ];
    let tells = [
        "\u{2014}",
        "delve",
        "tapestry",
        "elevate",
        "seamless",
        "robust",
        "leverage",
        "journey",
        "landscape",
        "realm",
        "pivotal",
        "crucial",
        "moreover",
        "furthermore",
        "in conclusion",
        "important to note",
        "effortless",
        "supercharge",
        "empower",
        "cutting-edge",
        "powerful",
        "digital twin",
        "reimagine",
    ];
    for page in pages {
        let page = page.to_lowercase();
        for tell in tells {
            assert!(!page.contains(tell), "{tell:?} in {:?}", page.lines().next());
        }
    }
}
