//! The taxi map builder: the node list, the route search, the fares and the route lines.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_formats::{TaxiPath, TaxiPathNode};
use benilla_protocol::messages::TaxiMask;
use benilla_ui::script::{TaxiUiState, UiScript};

use super::*;

fn mask_of(ids: &[u32]) -> TaxiMask {
    let mut mask = TaxiMask::default();
    for &id in ids {
        let word = ((id - 1) / 32) as usize;
        let bit = (id - 1) % 32;
        mask.0[word] |= 1 << bit;
    }
    mask
}

/// `0x4dc3d0`'s rounding: `1 - discount` stays f64 and only the product is stored as f32, so a
/// near-tie becomes an exact `.5` and rounds to even where the f64 shortcut rounds down.
#[test]
fn the_shown_fare_stores_only_the_product_as_f32() {
    let (d05, d10) = (f64::from(0.05f32), f64::from(0.1f32));
    let d15 = d10 + d05;
    // 0.1: 15 × 0.89999999850988388 = 13.4999999776, stored 13.5, to even 14; the f64
    // shortcut gives 13.
    assert_eq!(shown_fare(15, d10), 14);
    // 0.15: 30 × 0.84999999776482582 = 25.4999999329, stored 25.5, to even 26; and 110
    // (Stormwind to Sentinel Hill) = 93.4999997541, stored 93.5, to even 94.
    assert_eq!(shown_fare(30, d15), 26);
    assert_eq!(shown_fare(110, d15), 94);
    // 0.15 at 786437 stores 668471.4375, so 668471; repair's f32 multiplier gives 668472.
    assert_eq!(shown_fare(786_437, d15), 668_471);
    // 0.15 at 2097157 stores 1782583.5, to even 1782584; the discount narrowed to f32 first
    // (0.15000000596) would store 1782583.375, so 1782583.
    assert_eq!(shown_fare(2_097_157, d15), 1_782_584);
    // A plain case: 0.2 at 110 is 88, and no discount is the price.
    assert_eq!(shown_fare(110, d15 + d05), 88);
    assert_eq!(shown_fare(110, 0.0), 110);
}

/// A non-square rect, where cross-axis and same-axis denominators differ.
#[test]
fn projection_uses_cross_axis_denominators() {
    let cont = WorldMapContinent {
        map_id: 0,
        left_boundary: 0,
        right_boundary: 0,
        top_boundary: 0,
        bottom_boundary: 0,
        offset_x: 0.0,
        offset_y: 0.0,
        scale: 1.0,
        taxi_min: (0.0, 0.0),    // (Xmin, Ymin)
        taxi_max: (100.0, 50.0), // (Xmax, Ymax)
    };
    // worldX 50, worldY 0: u = (50 - 0) / 100 = 0.5 and v = (50 - 0) / 50 = 1.0; same-axis
    // denominators would give the reverse.
    let (u, v) = project(&cont, 50.0, 0.0);
    assert!((u - 0.5).abs() < 1e-6, "u divides by the X-span (got {u})");
    assert!((v - 1.0).abs() < 1e-6, "v divides by the Y-span (got {v})");
}

// --- A synthetic map: nodes on continent 1, hops flown over chosen points ---

/// A `TaxiNodes` row on continent 1 at world `(x, y)`, its two mount ids at `+0x38` and `+0x3c`.
fn row(id: u32, x: f32, y: f32, mounts: [u32; 2]) -> TaxiNode {
    TaxiNode {
        id,
        map_id: 1,
        pos: [x, y, 0.0],
        name: format!("node {id}"),
        mount_horde: mounts[0],
        mount_alliance: mounts[1],
    }
}

/// A continent-1 rect from `min` to `max`, `(x, y)` each.
fn rect(min: (f32, f32), max: (f32, f32)) -> WorldMapContinent {
    WorldMapContinent {
        map_id: 1,
        left_boundary: 0,
        right_boundary: 0,
        top_boundary: 0,
        bottom_boundary: 0,
        offset_x: 0.0,
        offset_y: 0.0,
        scale: 1.0,
        taxi_min: min,
        taxi_max: max,
    }
}

/// One `TaxiPath` row `from → to` at `cost`, id `from * 100 + to`, flown over `points` `(x, y)`.
type Hop<'a> = (u32, u32, u32, &'a [(f32, f32)]);

/// The catalogs of `rows` and `hops` on `rect`.
fn synthetic(rows: Vec<TaxiNode>, hops: &[Hop], cont: WorldMapContinent) -> TaxiCatalogs {
    let paths = hops.iter().map(|&(from, to, cost, _)| TaxiPath {
        id: from * 100 + to,
        from,
        to,
        cost,
    });
    let mut id = 0;
    let points = hops.iter().flat_map(|&(from, to, _, pts)| {
        pts.iter()
            .enumerate()
            .map(move |(i, &(x, y))| (from * 100 + to, i, x, y))
    });
    let points = points.map(|(path_id, i, x, y)| {
        id += 1;
        TaxiPathNode {
            id,
            path_id,
            node_index: i as u32,
            map_id: 1,
            pos: [x, y, 0.0],
            flags: 0,
            delay: 0,
        }
    });
    TaxiCatalogs::from_parts(
        TaxiNodes::from_rows(rows),
        TaxiPaths::from_rows(paths),
        &TaxiPathNodes::from_rows(points.collect::<Vec<_>>()),
        WorldMapContinentCatalog::from_rows([cont]),
    )
}

/// The map open at `current` knowing `known`.
fn open_at(current: u32, known: &[u32]) -> TaxiOpen {
    TaxiOpen {
        flightmaster: 0x42,
        nearest_node: current,
        known: mask_of(known),
    }
}

/// The built list pushed into a VM, as the feed pushes it.
fn vm_of(ui: Vec<TaxiUiNode>) -> UiScript {
    let mut s = UiScript::new().unwrap();
    s.set_taxi(Some(TaxiUiState {
        art: String::new(),
        nodes: ui,
    }));
    s
}

/// The list index of the node named `name`.
fn index_of(ui: &[TaxiUiNode], name: &str) -> usize {
    ui.iter()
        .position(|n| n.name == name)
        .unwrap_or_else(|| panic!("{name} listed"))
}

/// A path of one point is 0 long; one with no points, and a pair with only the forward row, weigh
/// the no-points length 99999997952 (`0x4dbc5d`).
#[test]
fn a_path_without_a_run_weighs_the_no_points_length() {
    let cat = synthetic(
        vec![
            row(1, 0.0, 0.0, [0, 0]),
            row(2, 100.0, 0.0, [0, 0]),
            row(3, 0.0, 100.0, [0, 0]),
        ],
        &[
            (1, 2, 1, &[(0.0, 0.0)]),
            (2, 1, 1, &[]),
            (1, 3, 1, &[(0.0, 0.0), (0.0, 100.0)]),
        ],
        rect((-1000.0, -1000.0), (1000.0, 1000.0)),
    );
    assert_eq!(cat.length_back(1, 2), 0.0);
    assert_eq!(cat.length_back(2, 1), 99_999_997_952.0);
    assert_eq!(cat.length_back(3, 1), 99_999_997_952.0, "no 3 → 1 row");
    assert_eq!(cat.length_back(1, 3), 100.0);
}

/// A hop `a → b` is weighed by the points of the path from `b` back to `a` (`0x4dbe01` passes the
/// reached slot first, `0x4dbbf2` reads `to * 256 + from`), summed point to point (`0x4dbc68` to
/// `0x4dbccd`), and the shorter total wins. Here 1 → 2 → 3 is short forward and by straight line,
/// but 3 → 2 runs a 1624-long detour; 1 → 4 → 3 sums 283 + 300 from 4 → 1 and 3 → 4.
#[test]
fn a_hop_weighs_the_points_of_the_path_back() {
    let cat = synthetic(
        vec![
            row(1, 0.0, 0.0, [0, 0]),
            row(2, 100.0, 0.0, [0, 0]),
            row(3, 100.0, 200.0, [0, 0]),
            row(4, -200.0, 200.0, [0, 0]),
        ],
        &[
            (1, 2, 10, &[(0.0, 0.0), (100.0, 0.0)]),
            (2, 1, 10, &[(100.0, 0.0), (0.0, 0.0)]),
            (2, 3, 20, &[(100.0, 0.0), (100.0, 200.0)]),
            (3, 2, 20, &[(100.0, 200.0), (900.0, 200.0), (100.0, 0.0)]),
            (1, 4, 40, &[(0.0, 0.0), (-200.0, 200.0)]),
            (4, 1, 40, &[(-200.0, 200.0), (0.0, 0.0)]),
            (
                4,
                3,
                80,
                &[
                    (-200.0, 200.0),
                    (-200.0, 900.0),
                    (100.0, 900.0),
                    (100.0, 200.0),
                ],
            ),
            (3, 4, 80, &[(100.0, 200.0), (-200.0, 200.0)]),
        ],
        rect((-1000.0, -1000.0), (1000.0, 1000.0)),
    );
    let (_, ui, resolved) =
        build_nodes(&open_at(1, &[1, 2, 3, 4]), &cat, Some(0.0)).expect("map builds");
    let three = index_of(&ui, "node 3");
    assert_eq!(resolved[three].chain, vec![1, 4, 3]);
    assert_eq!(
        resolved[three].cost, 120,
        "the fare rides along the chosen chain"
    );
    assert_eq!(
        ui[three].cost, 120,
        "no direct path: the shown fare is the chain's"
    );
    assert_eq!(ui[three].routes.len(), 2, "one line per hop");
}

/// Relaxation is depth first in slot order and keeps a route unless a later one is strictly
/// shorter (`0x4dbe2b`): of two equal 300-long chains the first found stays, though it has more
/// hops. Slot 2 is relaxed first, so 1 → 2 → 3 → 5 reaches 5 before 1 → 4 → 5.
#[test]
fn an_equal_route_found_later_does_not_replace_the_first() {
    let line = |a: f32, b: f32| [(a, 0.0), (b, 0.0)];
    let (l12, l21, l23, l32, l35, l53) = (
        line(0.0, 100.0),
        line(100.0, 0.0),
        line(100.0, 200.0),
        line(200.0, 100.0),
        line(200.0, 300.0),
        line(300.0, 200.0),
    );
    let (l14, l41, l45, l54) = (
        line(0.0, 150.0),
        line(150.0, 0.0),
        line(150.0, 300.0),
        line(300.0, 150.0),
    );
    let cat = synthetic(
        vec![
            row(1, 0.0, 0.0, [0, 0]),
            row(2, 100.0, 0.0, [0, 0]),
            row(3, 200.0, 0.0, [0, 0]),
            row(4, 150.0, 0.0, [0, 0]),
            row(5, 300.0, 0.0, [0, 0]),
        ],
        &[
            (1, 2, 1, &l12),
            (2, 1, 1, &l21),
            (2, 3, 1, &l23),
            (3, 2, 1, &l32),
            (3, 5, 1, &l35),
            (5, 3, 1, &l53),
            (1, 4, 5, &l14),
            (4, 1, 5, &l41),
            (4, 5, 5, &l45),
            (5, 4, 5, &l54),
        ],
        rect((-1000.0, -1000.0), (1000.0, 1000.0)),
    );
    let (_, ui, resolved) =
        build_nodes(&open_at(1, &[1, 2, 3, 4, 5]), &cat, Some(0.0)).expect("map builds");
    let five = index_of(&ui, "node 5");
    assert_eq!(resolved[five].chain, vec![1, 2, 3, 5]);
    assert_eq!(ui[five].cost, 3);
}

/// A destination with a direct path shows that path's price (`0x4dc44f` to `0x4dc488`), draws the
/// one segment from the current node (`0x4dc643`) and counts one route (`0x4dc170`), though the
/// search routes it 1 → 2 → 3, whose 241 beats the direct path's 1900-long return.
#[test]
fn a_direct_destination_keeps_its_own_price_and_line() {
    let cat = synthetic(
        vec![
            row(1, 0.0, 0.0, [0, 0]),
            row(2, 0.0, 100.0, [0, 0]),
            row(3, 100.0, 0.0, [0, 0]),
        ],
        &[
            (1, 3, 50, &[(0.0, 0.0), (100.0, 0.0)]),
            (
                3,
                1,
                50,
                &[(100.0, 0.0), (100.0, 900.0), (0.0, 900.0), (0.0, 0.0)],
            ),
            (1, 2, 10, &[(0.0, 0.0), (0.0, 100.0)]),
            (2, 1, 10, &[(0.0, 100.0), (0.0, 0.0)]),
            (2, 3, 10, &[(0.0, 100.0), (100.0, 0.0)]),
            (3, 2, 10, &[(100.0, 0.0), (0.0, 100.0)]),
        ],
        rect((-1000.0, -1000.0), (1000.0, 1000.0)),
    );
    let (_, ui, resolved) =
        build_nodes(&open_at(1, &[1, 2, 3]), &cat, Some(0.0)).expect("map builds");
    let three = index_of(&ui, "node 3");
    assert_eq!(
        resolved[three].chain,
        vec![1, 2, 3],
        "the search's own route"
    );
    assert_eq!(ui[three].cost, 50, "the direct path's price");
    let one = index_of(&ui, "node 1");
    let [[sx, sy, dx, dy]] = ui[three].routes[..] else {
        panic!("one segment: {:?}", ui[three].routes);
    };
    assert_eq!(((sx, sy), (dx, dy)), (ui[one].pos, ui[three].pos));
    let s = vm_of(ui);
    assert_eq!(
        s.eval::<i64>(&format!("return GetNumRoutes({})", three + 1))
            .unwrap(),
        1
    );
}

/// The route lines project with each axis over its own span (`0x4dc890`); the node positions
/// divide across (`0x4db978`, `0x4db995`). On a rect 100 wide in x and 50 in y they differ.
#[test]
fn route_lines_project_over_each_axis_own_span() {
    let cat = synthetic(
        vec![row(1, 10.0, 20.0, [0, 0]), row(2, 30.0, 40.0, [0, 0])],
        &[
            (1, 2, 10, &[(10.0, 20.0), (30.0, 40.0)]),
            (2, 1, 10, &[(30.0, 40.0), (10.0, 20.0)]),
        ],
        rect((0.0, 0.0), (100.0, 50.0)),
    );
    let (_, ui, _) = build_nodes(&open_at(1, &[1, 2]), &cat, Some(0.0)).expect("map builds");
    let two = index_of(&ui, "node 2");
    // u = (50 - y) / 50, v = (x - 0) / 100.
    assert_eq!(ui[two].routes, vec![[0.6, 0.1, 0.2, 0.3]]);
    // The node itself: u = (50 - 40) / 100, v = 30 / 50.
    assert_eq!(ui[two].pos, (0.1, 0.6));
}

/// A known node the search never reaches stays in the list typed `NONE` (`0x4db8a0` to
/// `0x4dba17`, `0x4dc512`), with its name and position; its fare is the start sum 999999
/// (`0x4db9d5`, `0x4dc495`) and its route count 999998 (`0x4dc18b`), and nothing is drawn or
/// sent. At Menethil Harbor knowing Stormwind but not Ironforge: no path joins the two.
#[test]
fn a_known_node_with_no_route_stays_listed_as_none() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let cat = TaxiCatalogs::load(&mut chain).expect("taxi DBCs");
    let (_, ui, resolved) = build_nodes(&open_at(7, &[2, 7]), &cat, Some(0.0)).expect("map");
    assert_eq!(resolved[0].node, 2);
    assert!(resolved[0].chain.is_empty(), "no route");
    let pos = ui[0].pos;
    let s = vm_of(ui);
    let text = |lua: &str| s.eval::<String>(lua).unwrap();
    let number = |lua: &str| s.eval::<f64>(lua).unwrap();
    assert_eq!(number("return NumTaxiNodes()"), 2.0);
    assert_eq!(text("return TaxiNodeName(1)"), cat.node_name(2).unwrap());
    assert_eq!(text("return TaxiNodeGetType(1)"), "NONE");
    assert_eq!(text("return TaxiNodeGetType(2)"), "CURRENT");
    assert_eq!(number("return TaxiNodeCost(1)"), 999_999.0);
    assert_eq!(number("return GetNumRoutes(1)"), 999_998.0);
    assert_eq!(number("return GetNumRoutes(2)"), 0.0);
    assert_eq!(number("return TaxiGetSrcX(1, 1)"), 0.0);
    let (x, y) = s.eval::<(f32, f32)>("return TaxiNodePosition(1)").unwrap();
    assert_eq!((x, y), pos);
}
