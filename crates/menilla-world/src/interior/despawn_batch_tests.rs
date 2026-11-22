use super::*;

type Input = (NodeHandle, f32, BTreeSet<NodeHandle>);

struct Fixture {
    _scene: Scene,
    _assets: AssetServer,
    sequential: WorldRooms,
    batched: WorldRooms,
    roots: [NodeHandle; 3],
    parts: [Vec<NodeHandle>; 3],
    foreign: NodeHandle,
}

#[derive(Debug, PartialEq)]
struct State {
    root: NodeHandle,
    alpha: Option<u32>,
    nodes: BTreeSet<NodeHandle>,
    constants: Vec<(NodeHandle, u32)>,
    writer_reusable: bool,
    writer_any: bool,
    writer_visible_parts: u64,
}

fn states(rooms: &WorldRooms) -> Vec<State> {
    rooms
        .bindings
        .iter()
        .map(|binding| State {
            root: binding.root,
            alpha: binding.despawn_alpha.map(f32::to_bits),
            nodes: binding.despawn_nodes.clone(),
            constants: binding
                .despawn_constant_alphas
                .iter()
                .map(|(&node, &alpha)| (node, alpha.to_bits()))
                .collect(),
            writer_reusable: binding
                .writer_memo
                .can_reuse(0, true, PartGate::default(), || PartVisibilityKey::Scene(0)),
            writer_any: binding.writer_memo.any(),
            writer_visible_parts: binding.writer_memo.visible_parts(),
        })
        .collect()
}

impl Fixture {
    fn new() -> Self {
        let assets = AssetServer::new();
        let mut decoded = menilla_assets::DecodedModel::static_mesh(
            "despawn-batch-oracle",
            vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            vec![[0., 0., 1.]; 3],
            vec![[0., 0.], [1., 0.], [0., 1.]],
            vec![0, 1, 2],
            vec![255; 4],
            [1, 1],
        )
        .unwrap();
        let duplicate = decoded.meshes[0].clone();
        decoded.meshes.extend([duplicate.clone(), duplicate]);
        let model =
            menilla_assets::publish_decoded_appearance(&assets, "despawn-batch-oracle", &decoded)
                .unwrap();
        let prefab = assets.prefabs.get(model.handle).unwrap();
        let mut scene = Scene::new();
        let roots = std::array::from_fn(|_| scene.instantiate(prefab.as_ref()));
        let mut sequential = WorldRooms::default();
        let mut batched = WorldRooms::default();
        for root in roots {
            for rooms in [&mut sequential, &mut batched] {
                assert_eq!(
                    rooms
                        .bind_model(&mut scene, &assets, root, &model, None, None)
                        .unwrap(),
                    3
                );
            }
        }
        // A real held model keeps its own binding below the retiring body.
        scene.attach(roots[1], roots[0]);
        let parts = std::array::from_fn(|i| {
            sequential.bindings[i]
                .parts
                .iter()
                .map(|part| part.node)
                .collect()
        });
        let foreign = scene.create_node();
        Self {
            _scene: scene,
            _assets: assets,
            sequential,
            batched,
            roots,
            parts,
            foreign,
        }
    }

    fn seed(&mut self) {
        for rooms in [&mut self.sequential, &mut self.batched] {
            for binding in &mut rooms.bindings {
                binding.despawn_alpha = Some(0.9375);
                binding.despawn_nodes = binding.parts.iter().map(|part| part.node).collect();
                binding.despawn_constant_alphas = binding
                    .parts
                    .iter()
                    .map(|part| (part.node, 0.875))
                    .collect();
                binding.writer_memo.remember(
                    0,
                    PartVisibilityKey::Scene(0),
                    PartGate::default(),
                    true,
                    3,
                );
            }
        }
    }

    fn compare(&mut self, inputs: &[Input]) -> Vec<State> {
        self.seed();
        // Missing entries are intentional: the last matching fade must clear
        // a previous constant entry rather than carry it into the new set.
        let constants: BTreeMap<_, _> = self
            .parts
            .iter()
            .flat_map(|parts| [(parts[0], 0.25), (parts[1], 0.75)])
            .collect();
        for (root, alpha, nodes) in inputs {
            self.sequential
                .set_actor_despawn_alpha(*root, *alpha, nodes, &constants);
        }
        let batch: Vec<_> = inputs
            .iter()
            .map(|(root, alpha, nodes)| (*root, *alpha, nodes))
            .collect();
        self.batched.set_actor_despawn_alphas(&batch, &constants);
        let expected = states(&self.sequential);
        let actual = states(&self.batched);
        assert_eq!(actual, expected);
        actual
    }
}

fn nodes(nodes: impl IntoIterator<Item = NodeHandle>) -> BTreeSet<NodeHandle> {
    nodes.into_iter().collect()
}

#[test]
fn batched_despawn_preserves_root_alpha_and_last_whole_attachment_match() {
    let mut fixture = Fixture::new();
    let [body, held, untouched] = fixture.roots;
    let (a, b) = (fixture.parts[0].clone(), fixture.parts[1].clone());
    let foreign = fixture.foreign;
    fixture.compare(&[]);
    let state = fixture.compare(&[
        (body, 0.4, nodes([a[0], a[1], b[0]])),
        (held, 0.2, nodes([b[1], a[2]])),
    ]);
    // The held input replaces the body's node set, but not its own root alpha.
    assert_eq!(state[0].alpha, Some(0.4f32.to_bits()));
    assert_eq!(state[0].nodes, nodes([a[2]]));
    assert!(state[0].constants.is_empty());
    assert_eq!(state[1].alpha, Some(0.2f32.to_bits()));
    assert_eq!(state[1].nodes, nodes([b[1]]));
    assert_eq!(state[2].root, untouched);
    assert!(state[2].writer_reusable);
    let state = fixture.compare(&[(held, 0.2, nodes([b[1]])), (body, 0.4, nodes([a[0], b[0]]))]);
    assert_eq!(state[1].alpha, Some(0.2f32.to_bits()));
    assert_eq!(state[1].nodes, nodes([b[0]]));
    let state = fixture.compare(&[(foreign, 0.1, nodes([a[0]])), (foreign, 0.9, nodes([a[1]]))]);
    assert_eq!(state[0].alpha, Some(0.9375f32.to_bits()));
    assert_eq!(state[0].nodes, nodes([a[1]]));
    let state = fixture.compare(&[
        (body, 0.4, nodes([a[0], b[0]])),
        (body, -0., BTreeSet::new()),
    ]);
    assert_eq!(state[0].alpha, Some((-0.0f32).to_bits()));
    assert!(state[0].nodes.is_empty());
    assert!(state[0].constants.is_empty());
    assert!(!state[0].writer_reusable);

    // Re-dress the already nested body: its registered model now really shares
    // physical held leaves with the held binding, not just overlapping inputs.
    let model = fixture.batched.binding(body).unwrap().resources.model.clone();
    for rooms in [&mut fixture.sequential, &mut fixture.batched] {
        rooms.redress_model(&mut fixture._scene, &fixture._assets, body, &model).unwrap();
    }
    let state = fixture.compare(&[
        (body, 0.4, nodes([a[0], b[0]])),
        (held, 0.2, nodes([b[1]])),
    ]);
    assert_eq!(state[0].alpha, Some(0.4f32.to_bits()));
    assert_eq!(state[0].nodes, nodes([b[1]]));
    assert_eq!(state[1].nodes, nodes([b[1]]));

    // Reparent then redress through the real owner; old edges must disappear.
    fixture._scene.attach(held, foreign);
    for rooms in [&mut fixture.sequential, &mut fixture.batched] {
        rooms.redress_model(&mut fixture._scene, &fixture._assets, body, &model).unwrap();
    }
    let state = fixture.compare(&[(held, 0.2, nodes([b[1]]))]);
    assert!(state[0].writer_reusable, "redressed body is no longer touched by held leaves");
    assert_eq!(state[1].nodes, nodes([b[1]]));

    // Frame/reuse invalidation is optional; actual retirement membership is not.
    for rooms in [&mut fixture.sequential, &mut fixture.batched] {
        rooms.set_visibility_reuse(false);
        rooms.clear_frame();
    }
    let state = fixture.compare(&[
        (body, 0.3, nodes([a[0]])),
        (held, 0.2, nodes([b[1]])),
    ]);
    assert_eq!(state[0].alpha, Some(0.3f32.to_bits()));
    assert_eq!(state[0].nodes, nodes([a[0]]));
    assert_eq!(state[1].nodes, nodes([b[1]]));
}

#[test]
fn batched_despawn_matches_sequential_for_overlapping_and_repeated_inputs() {
    let mut fixture = Fixture::new();
    let roots = [
        fixture.roots[0],
        fixture.roots[1],
        fixture.roots[2],
        fixture.foreign,
    ];
    let candidates: Vec<_> = fixture
        .parts
        .iter()
        .flatten()
        .copied()
        .chain([fixture.foreign])
        .collect();
    let alphas = [
        0.,
        -0.,
        0.25,
        1.,
        f32::INFINITY,
        f32::from_bits(0x7fc0_1234),
    ];
    let mut word = 0x7c40_3d05_u32;
    for _ in 0..128 {
        let mut inputs = Vec::new();
        for _ in 0..8 {
            word = word.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let root = roots[(word as usize >> 8) % roots.len()];
            let alpha = alphas[(word as usize >> 16) % alphas.len()];
            let parts = candidates
                .iter()
                .enumerate()
                .filter_map(|(i, &node)| ((word >> i) & 1 != 0).then_some(node))
                .collect();
            inputs.push((root, alpha, parts));
        }
        fixture.compare(&inputs);
    }
}
