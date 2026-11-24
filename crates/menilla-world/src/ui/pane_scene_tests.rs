use super::*;

const SIZE: [u32; 2] = [32, 32];

fn publish(
    pool: &mut RetainedTexturePool,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    color: wgpu::Color,
) -> RetainedTextureView {
    let slot = pool
        .acquire(|| RetainedTextureView::new(create_pane_target(device, SIZE)))
        .expect("available pane target");
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: pool.target(slot).view(),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
    queue.submit([encoder.finish()]);
    pool.publish(slot);
    pool.current().unwrap()
}

fn sample(engine: &mut Engine, blit: &mut Blit, lease: &RetainedTextureView) -> [u8; 4] {
    engine
        .compose_frame()
        .unwrap()
        .add_custom_pass(HookStage::AfterPostProcess, |graph, bb| {
            let source = lease.import_attachment(graph, "leased pane");
            let surface_out = blit.wire(graph, source, Some(bb.surface_out), false);
            GraphBlackboard { surface_out, ..bb }
        })
        .render();
    let pixels = engine.renderer.readback_pixels().unwrap();
    assert_eq!(pixels.len(), (SIZE[0] * SIZE[1] * 4) as usize);
    pixels[..4].try_into().unwrap()
}

#[test]
#[ignore = "requires a native headless GPU"]
fn retained_model_pane_preserves_pixels_until_all_readers_release() {
    fn assert_send<T: Send + 'static>() {}
    assert_send::<RetainedTextureView>();

    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(SIZE[0], SIZE[1], None)).unwrap();
    let scene = engine.scene_manager.create_active();
    scene.active_camera = Some(scene.add_camera(Camera::new_perspective(45., 1., 0.1)));
    engine.update(0.);
    let device = engine.renderer.device().unwrap().clone();
    let queue = engine.renderer.queue().unwrap().clone();
    let mut pool = RetainedTexturePool::default();
    let mut consumer = Blit::default();
    let red = publish(&mut pool, &device, &queue, wgpu::Color::RED);
    let red_target = red.tracked_view().id();
    let green = publish(&mut pool, &device, &queue, wgpu::Color::GREEN);
    let blue = publish(&mut pool, &device, &queue, wgpu::Color::BLUE);

    assert!(
        pool.acquire(|| panic!("pool allocated past its bound"))
            .is_none(),
        "all pane targets are leased"
    );
    assert_eq!(sample(&mut engine, &mut consumer, &red), [255, 0, 0, 255]);
    let old_reader = red.clone();
    drop(red);
    assert!(
        pool.acquire(|| panic!("pool allocated past its bound"))
            .is_none(),
        "an older reader still holds the target"
    );
    drop(old_reader);
    let white = publish(&mut pool, &device, &queue, wgpu::Color::WHITE);
    assert_eq!(white.tracked_view().id(), red_target);
    assert_eq!(
        sample(&mut engine, &mut consumer, &white),
        [255, 255, 255, 255]
    );
    assert_eq!(sample(&mut engine, &mut consumer, &green), [0, 255, 0, 255]);

    // Resizing replaces the producer's pool without invalidating readers'
    // resources from the previous image size.
    drop(pool);
    assert_eq!(sample(&mut engine, &mut consumer, &blue), [0, 0, 255, 255]);
}
