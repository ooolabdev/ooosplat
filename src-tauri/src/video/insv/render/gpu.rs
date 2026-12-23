//! Per-clip compute pipeline. Calibration, IMU sampling and seam selection use
//! the CPU renderer's grid. Only the raw lenses and a band of that grid cross
//! to the device. Interpolation, both image reads and blending are per pixel.
use super::{grid_step, Frame, Seam};
use crate::video::insv::GpuTarget;
use image::RgbImage;
use ooo_splat_inference::gpu_adapter::{bytemuck, for_stitch, pollster::block_on, wgpu as w};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const SHADER: &str = include_str!("stitch.wgsl");
const MIB: usize = 1 << 20;
const HEADER: usize = 6;
const NODE: usize = 5;

struct Plan {
    step: usize,
    columns: usize,
    rows: usize,
    plane_bytes: usize,
    grid_bytes: usize,
    output_bytes: usize,
    upload_bytes: usize,
}

impl Plan {
    fn new(side: usize, budget: u64) -> Option<Self> {
        if !(16..=8192).contains(&side) {
            return None;
        }
        let budget = budget.min(256 << 20) as usize;
        let step = grid_step(side);
        let columns = (2 * side).div_ceil(step) + 1;
        let rows = (MIB / side).min(512) / step * step;
        let plane_bytes = (3 * side * side).next_multiple_of(4);
        let grid_bytes = 4 * (HEADER + NODE * columns * (rows / step + 1));
        let output_bytes = 8 * side * rows;
        // Charge both lenses, grid and grid staging, output and readback.
        // Reserve the remaining space for bounded queue.write_buffer copies.
        let resident = 2 * (plane_bytes + grid_bytes + output_bytes);
        let upload_bytes = (budget.checked_sub(resident)? / 4) * 4;
        if upload_bytes < MIB || plane_bytes > 128 * MIB {
            return None;
        }
        Some(Self {
            step,
            columns,
            rows,
            plane_bytes,
            grid_bytes,
            output_bytes,
            upload_bytes,
        })
    }
}

pub(crate) struct Renderer {
    plan: Plan,
    device: w::Device,
    queue: w::Queue,
    failed: Arc<AtomicBool>,
    pipeline: w::ComputePipeline,
    bindings: w::BindGroup,
    lenses: [w::Buffer; 2],
    grid: w::Buffer,
    output: w::Buffer,
    readback: w::Buffer,
    nodes: Vec<f32>,
    #[cfg(test)]
    pub(crate) interrupt_after_band: Option<CancellationToken>,
}

impl Renderer {
    pub(crate) fn open(target: &GpuTarget, side: u32, cancel: &CancellationToken) -> Option<Self> {
        let plan = Plan::new(side as usize, target.budget_bytes)?;
        let adapter = for_stitch(&target.binding, &target.physical)?;
        let limits = w::Limits::downlevel_defaults();
        if cancel.is_cancelled() || !limits.check_limits(&adapter.limits()) {
            return None;
        }
        let (device, queue) = block_on(adapter.request_device(&w::DeviceDescriptor {
            label: Some("INSV panorama"),
            required_limits: limits,
            memory_hints: w::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .ok()?;
        let failed = Arc::new(AtomicBool::new(false));
        let lost = failed.clone();
        device.set_device_lost_callback(move |_, _| lost.store(true, Ordering::Release));
        let error = failed.clone();
        device.on_uncaptured_error(Arc::new(move |_| error.store(true, Ordering::Release)));
        let module = device.create_shader_module(w::ShaderModuleDescriptor {
            label: Some("INSV dual-lens sampling"),
            source: w::ShaderSource::Wgsl(SHADER.into()),
        });
        if failed.load(Ordering::Acquire) || cancel.is_cancelled() {
            return None;
        }
        let pipeline = device.create_compute_pipeline(&w::ComputePipelineDescriptor {
            label: Some("INSV ERP"),
            layout: None,
            module: &module,
            entry_point: Some("stitch"),
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |bytes, usage| {
            device.create_buffer(&w::BufferDescriptor {
                label: None,
                size: bytes as u64,
                usage,
                mapped_at_creation: false,
            })
        };
        use w::BufferUsages as U;
        let input = U::STORAGE | U::COPY_DST;
        let lenses = std::array::from_fn(|_| buffer(plan.plane_bytes, input));
        let grid = buffer(plan.grid_bytes, input);
        let output = buffer(plan.output_bytes, U::STORAGE | U::COPY_SRC | U::COPY_DST);
        let readback = buffer(plan.output_bytes, U::MAP_READ | U::COPY_DST);
        if failed.load(Ordering::Acquire) || cancel.is_cancelled() {
            return None;
        }
        let entries = [&lenses[0], &lenses[1], &grid, &output];
        let bindings = device.create_bind_group(&w::BindGroupDescriptor {
            label: Some("INSV render resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &std::array::from_fn::<_, 4, _>(|i| w::BindGroupEntry {
                binding: i as u32,
                resource: entries[i].as_entire_binding(),
            }),
        });
        if failed.load(Ordering::Acquire) {
            return None;
        }
        let nodes = Vec::with_capacity(plan.grid_bytes / 4);
        Some(Self {
            plan,
            device,
            queue,
            failed,
            pipeline,
            bindings,
            lenses,
            grid,
            output,
            readback,
            nodes,
            #[cfg(test)]
            interrupt_after_band: None,
        })
    }

    fn check(&self, cancel: &CancellationToken) -> Option<()> {
        (!cancel.is_cancelled() && !self.failed.load(Ordering::Acquire)).then_some(())
    }

    fn wait(&self, ready: mpsc::Receiver<bool>, cancel: &CancellationToken) -> Option<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            self.check(cancel)?;
            self.device.poll(w::PollType::Poll).ok()?;
            match ready.recv_timeout(Duration::from_millis(1)) {
                Ok(true) => return self.check(cancel),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                _ => break,
            }
        }
        None
    }

    fn upload(&self, frame: &Frame<'_>, cancel: &CancellationToken) -> Option<()> {
        // In a small budget flush staging copies before scheduling more.
        // A typical 2K frame fits in one submission with the first band.
        let flush = self.plan.upload_bytes < 2 * self.plan.plane_bytes;
        for (buffer, lens) in self.lenses.iter().zip(frame.lenses) {
            for (i, bytes) in lens.as_raw().chunks(self.plan.upload_bytes).enumerate() {
                self.check(cancel)?;
                let offset = (i * self.plan.upload_bytes) as u64;
                let n = bytes.len() / 4 * 4;
                if n != 0 {
                    self.queue.write_buffer(buffer, offset, &bytes[..n]);
                }
                if n < bytes.len() {
                    let mut tail = [0; 4];
                    tail[..bytes.len() - n].copy_from_slice(&bytes[n..]);
                    self.queue.write_buffer(buffer, offset + n as u64, &tail);
                }
                if flush {
                    let (tx, rx) = mpsc::sync_channel(1);
                    self.queue.submit([]);
                    self.queue.on_submitted_work_done(move || {
                        let _ = tx.send(true);
                    });
                    self.wait(rx, cancel)?;
                }
            }
        }
        self.check(cancel)
    }

    pub(crate) fn render(
        &mut self,
        frame: &Frame<'_>,
        cancel: &CancellationToken,
    ) -> Option<RgbImage> {
        self.check(cancel)?;
        let seam = Seam::new(frame, cancel).ok()?;
        self.upload(frame, cancel)?;
        let plan = &self.plan;
        let width = 2 * frame.size;
        let mut rgb = Vec::with_capacity(width * frame.size * 3);
        for y in (0..frame.size).step_by(plan.rows) {
            let rows = (frame.size - y).min(plan.rows);
            self.nodes.clear();
            self.nodes.extend([
                frame.size as f32,
                plan.step as f32,
                plan.columns as f32,
                rows as f32,
                seam.gain[0],
                seam.gain[1],
            ]);
            for j in 0..=rows.div_ceil(plan.step) {
                self.check(cancel)?;
                for i in 0..plan.columns {
                    let n = frame.node(i * plan.step, y + j * plan.step, &seam);
                    for uv in n.uv {
                        self.nodes.extend(uv.unwrap_or([-1.; 2]));
                    }
                    self.nodes.push(n.seam);
                }
            }
            let bytes = (rows * width * 4) as u64;
            self.check(cancel)?;
            self.queue
                .write_buffer(&self.grid, 0, bytemuck::cast_slice(&self.nodes));
            let mut encoder = self.device.create_command_encoder(&Default::default());
            // Any unwritten or uncovered pixel must invalidate this frame.
            encoder.clear_buffer(&self.output, 0, Some(bytes));
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.bindings, &[]);
                pass.dispatch_workgroups((width as u32).div_ceil(8), (rows as u32).div_ceil(8), 1);
            }
            encoder.copy_buffer_to_buffer(&self.output, 0, &self.readback, 0, Some(bytes));
            self.check(cancel)?;
            self.queue.submit([encoder.finish()]);
            let slice = self.readback.slice(..bytes);
            let (tx, rx) = mpsc::sync_channel(1);
            slice.map_async(w::MapMode::Read, move |result| {
                let _ = tx.send(result.is_ok());
            });
            self.wait(rx, cancel)?;
            {
                let mapped = slice.get_mapped_range().ok()?;
                for [r, g, b, complete] in mapped.as_chunks::<4>().0 {
                    if *complete != 255 {
                        return None;
                    }
                    rgb.extend_from_slice(&[*r, *g, *b]);
                }
            }
            self.readback.unmap();
            #[cfg(test)]
            if let Some(token) = self.interrupt_after_band.take() {
                token.cancel();
                self.failed.store(true, Ordering::Release);
            }
        }
        self.check(cancel)?;
        RgbImage::from_raw(width as u32, frame.size as u32, rgb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_and_memory_plan_are_bounded_without_hardware() {
        let module = w::naga::front::wgsl::parse_str(SHADER).unwrap();
        w::naga::valid::Validator::new(
            w::naga::valid::ValidationFlags::all(),
            w::naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
        assert_eq!(module.entry_points.len(), 1);
        assert!(Plan::new(3840, 64 << 20).is_none());
        assert!(Plan::new(8192, u64::MAX).is_none());
        for side in [1024, 1920, 2880, 3840, 4096] {
            let plan = Plan::new(side, 128 << 20).unwrap();
            assert!(plan.rows.is_multiple_of(plan.step));
            assert!(plan.output_bytes <= 8 * MIB);
            assert!(
                2 * (plan.plane_bytes + plan.grid_bytes + plan.output_bytes) + plan.upload_bytes
                    <= 128 * MIB
            );
        }
    }
}
