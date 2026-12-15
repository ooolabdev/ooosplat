//! Native WebGPU computation, in the isolated geometry worker. The shader
//! certifies predicates with conservative intervals; the original f64 code
//! handles indeterminate pairs. The shared scheduler supplies the exact or
//! bounded view domain; tiling never changes the raster or point domain.
use crate::{
    error, geometry_core as core,
    geometry_job::{self as job, AdapterBinding, Fallback, Operation, Output, Request, Stats},
    geometry_schedule as schedule, Result,
};
use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use wgpu as w;

const SHADER: &str = include_str!("geometry_gpu.wgsl");
const HEADER: usize = 8;
const CAMERA_WORDS: usize = 40;
const POINT_WORDS: usize = 24;
const RESULT_WORDS: usize = 3;
const MAX_VIEWS: usize = 32;
const TILE: usize = 16384;

fn valid_masks(masks: [u32; 3], views: usize) -> bool {
    let [a, b, c] = masks;
    let allowed = if views == 32 {
        u32::MAX
    } else {
        (1u32 << views) - 1
    };
    (a | b | c) & !allowed == 0 && a & b == 0 && a & c == 0 && b & c == 0
}

fn backend(name: &str) -> Option<(w::Backend, w::Backends)> {
    match name {
        "Vulkan" => Some((w::Backend::Vulkan, w::Backends::VULKAN)),
        "Metal" => Some((w::Backend::Metal, w::Backends::METAL)),
        "Dx12" => Some((w::Backend::Dx12, w::Backends::DX12)),
        _ => None,
    }
}
fn device_matches(info: &w::AdapterInfo, binding: &AdapterBinding) -> bool {
    let kind = match info.device_type {
        w::DeviceType::DiscreteGpu => "DiscreteGpu",
        w::DeviceType::IntegratedGpu => "IntegratedGpu",
        _ => return false,
    };
    let pci = |v: &str| v.trim().to_ascii_lowercase();
    kind == binding.kind
        && info.name == binding.name
        && info.vendor == binding.vendor_id
        && info.device == binding.device_id
        && (binding.registry_id.is_none() || info.backend == w::Backend::Metal)
        && backend(&binding.backend).is_some_and(|(b, _)| info.backend == b)
        && binding.pci_bus_id.as_ref().is_none_or(|expected| {
            !info.device_pci_bus_id.is_empty() && pci(expected) == pci(&info.device_pci_bus_id)
        })
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn native_match(
    adapter: &w::Adapter,
    binding: &AdapterBinding,
    adapters: &[w::Adapter],
) -> Option<()> {
    let target = crate::native_adapter::pci_address(binding.pci_bus_id.as_ref()?)?;
    let inventory = crate::native_adapter::inventory()?;
    let gpu = crate::native_gpu::vulkan(&adapter.get_info(), &inventory)?;
    // A second ICD advertising the same function must not silently win
    // because only one of the driver-specific display names matched.
    (gpu.pci_bus_id == target
        && adapters
            .iter()
            .filter(|a| {
                crate::native_adapter::pci_address(&a.get_info().device_pci_bus_id).as_ref()
                    == Some(&target)
            })
            .count()
            == 1)
        .then_some(())
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn native_match(
    adapter: &w::Adapter,
    binding: &AdapterBinding,
    adapters: &[w::Adapter],
) -> Option<()> {
    if adapters.len() != 1 || binding.pci_bus_id.is_some() {
        return None;
    }
    let inventory = crate::native_adapter::inventory()?;
    let info = adapter.get_info();
    // SAFETY: keep the HAL guard alive for the read-only MTLDevice property
    // access. Neither the raw device nor any resource is retained or released.
    let id: u64 = unsafe {
        let metal = adapter.as_hal::<w::hal::api::Metal>()?;
        objc2::msg_send![metal.raw_device(), registryID]
    };
    (Some(id) == binding.registry_id && crate::native_gpu::metal(&info, id, &inventory))
        .then_some(())
}

#[cfg(not(any(
    windows,
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
fn native_match(_: &w::Adapter, _: &AdapterBinding, _: &[w::Adapter]) -> Option<()> {
    None
}

struct Gpu {
    device: w::Device,
    queue: w::Queue,
    module: w::ShaderModule,
    lost: Arc<AtomicBool>,
    budget: u64,
    binding_limit: u64,
    stats: Stats,
}
impl Gpu {
    fn open(binding: &AdapterBinding, budget: u64) -> Result<Self> {
        let (_, backends) = backend(&binding.backend).ok_or(Fallback::AdapterUnavailable)?;
        let instance = w::Instance::new(w::InstanceDescriptor {
            backends,
            ..w::InstanceDescriptor::new_without_display_handle()
        });
        let adapters = pollster::block_on(instance.enumerate_adapters(backends));
        let mut matched = adapters
            .iter()
            .filter(|a| device_matches(&a.get_info(), binding));
        let adapter = matched.next().ok_or(Fallback::AdapterUnavailable)?;
        if matched.next().is_some() {
            return Err(Fallback::AdapterUnconfirmed.into());
        }
        #[cfg(not(windows))]
        native_match(adapter, binding, &adapters).ok_or(Fallback::AdapterUnconfirmed)?;
        let supported = adapter.limits();
        let binding_limit = supported
            .max_storage_buffer_binding_size
            .min(supported.max_buffer_size)
            .min(budget);
        let mut limits = w::Limits::downlevel_defaults();
        limits.max_storage_buffer_binding_size = binding_limit;
        limits.max_buffer_size = supported.max_buffer_size.min(budget);
        if binding_limit < 1024 * 1024 || !limits.check_limits(&supported) {
            return Err(Fallback::IncompatibleLimits.into());
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&w::DeviceDescriptor {
            label: Some("OOOSplat geometry compute"),
            required_limits: limits,
            memory_hints: w::MemoryHints::MemoryUsage,
            ..Default::default()
        }))?;
        let lost = Arc::new(AtomicBool::new(false));
        let flag = lost.clone();
        device.set_device_lost_callback(move |_, _| {
            flag.store(true, Ordering::Release);
        });
        let validation = device.push_error_scope(w::ErrorFilter::Validation);
        let module = device.create_shader_module(w::ShaderModuleDescriptor {
            label: Some("Exact geometry predicates"),
            source: w::ShaderSource::Wgsl(SHADER.into()),
        });
        if let Some(e) = pollster::block_on(validation.pop()) {
            return Err(e.into());
        }
        Ok(Self {
            device,
            queue,
            module,
            lost,
            budget,
            binding_limit,
            stats: Stats::default(),
        })
    }
    fn check(&self) -> Result<()> {
        if self.lost.load(Ordering::Acquire) {
            return Err(error("Geometry compute GPU device lost"));
        }
        Ok(())
    }
    fn allocation<T>(&self, f: impl FnOnce() -> T) -> Result<T> {
        self.check()?;
        let scope = self.device.push_error_scope(w::ErrorFilter::OutOfMemory);
        let value = f();
        let failure = pollster::block_on(scope.pop());
        self.check()?;
        if let Some(e) = failure {
            self.device.poll(w::PollType::Poll)?;
            self.check()?;
            return match e {
                w::Error::OutOfMemory { .. } => Err(Fallback::AllocationOom.into()),
                _ => Err(e.into()),
            };
        }
        Ok(value)
    }
    fn buffer(&self, size: u64, usage: w::BufferUsages, mapped: bool) -> Result<w::Buffer> {
        if size == 0 || size > self.binding_limit {
            return Err(Fallback::IncompatibleLimits.into());
        }
        self.allocation(|| {
            self.device.create_buffer(&w::BufferDescriptor {
                label: Some("geometry data"),
                size,
                usage,
                mapped_at_creation: mapped,
            })
        })
    }
    fn upload(&self, data: &[u32]) -> Result<w::Buffer> {
        let bytes: &[u8] = bytemuck::cast_slice(data);
        let buffer = self.buffer(bytes.len() as u64, w::BufferUsages::STORAGE, true)?;
        buffer
            .slice(..)
            .get_mapped_range_mut()?
            .copy_from_slice(bytes);
        buffer.unmap();
        Ok(buffer)
    }
    fn pipeline(&self, entry: &str) -> Result<w::ComputePipeline> {
        let validation = self.device.push_error_scope(w::ErrorFilter::Validation);
        let pipeline = self.allocation(|| {
            self.device
                .create_compute_pipeline(&w::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: None,
                    module: &self.module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let invalid = pollster::block_on(validation.pop());
        if let Some(e) = invalid {
            return Err(e.into());
        }
        pipeline
    }
}

struct Scratch {
    target: w::Buffer,
    result: w::Buffer,
    readback: w::Buffer,
    bytes: u64,
    count: usize,
}
impl Scratch {
    fn new(gpu: &Gpu, count: usize, target_words: usize) -> Result<Self> {
        let target_bytes = (target_words * 4) as u64;
        let result_bytes = (count * RESULT_WORDS * 4) as u64;
        let bytes = target_bytes + 2 * result_bytes;
        // Reserve one upload of the target as well: backend-internal allocator
        // overhead is not a reported VRAM measurement.
        if bytes + target_bytes >= gpu.budget {
            return Err(Fallback::IncompatibleLimits.into());
        }
        Ok(Self {
            target: gpu.buffer(
                target_bytes,
                w::BufferUsages::STORAGE | w::BufferUsages::COPY_DST,
                false,
            )?,
            result: gpu.buffer(
                result_bytes,
                w::BufferUsages::STORAGE | w::BufferUsages::COPY_SRC,
                false,
            )?,
            readback: gpu.buffer(
                result_bytes,
                w::BufferUsages::COPY_DST | w::BufferUsages::MAP_READ,
                false,
            )?,
            bytes: bytes + target_bytes,
            count,
        })
    }
    fn dispatch(
        &self,
        gpu: &mut Gpu,
        pipeline: &w::ComputePipeline,
        neighbors: &w::Buffer,
        target: &[u32],
        n: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<[u32; 3]>> {
        core::cancelled(cancel)?;
        if n == 0 || n > self.count || target.len() as u64 * 4 > self.target.size() {
            return Err(error("Geometry compute dispatch domain mismatch"));
        }
        gpu.allocation(|| {
            gpu.queue
                .write_buffer(&self.target, 0, bytemuck::cast_slice(target))
        })?;
        let group = gpu.device.create_bind_group(&w::BindGroupDescriptor {
            label: Some("geometry batch"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                w::BindGroupEntry {
                    binding: 0,
                    resource: neighbors.as_entire_binding(),
                },
                w::BindGroupEntry {
                    binding: 1,
                    resource: self.target.as_entire_binding(),
                },
                w::BindGroupEntry {
                    binding: 2,
                    resource: self.result.as_entire_binding(),
                },
            ],
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups((n as u32).div_ceil(64), 1, 1);
        }
        let size = (n * RESULT_WORDS * 4) as u64;
        encoder.copy_buffer_to_buffer(&self.result, 0, &self.readback, 0, Some(size));
        // Only typed allocations are eligible for the small-batch OOM retry.
        // Submission errors, timeouts, or failed map/device loss propagate.
        let submission = gpu.queue.submit([encoder.finish()]);
        let slice = self.readback.slice(..size);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        slice.map_async(w::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        gpu.device.poll(w::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(Duration::from_secs(120)),
        })?;
        gpu.check()?;
        rx.recv_timeout(Duration::from_secs(1))??;
        let mapped = slice.get_mapped_range()?;
        let result = bytemuck::cast_slice::<u8, [u32; 3]>(&mapped).to_vec();
        drop(mapped);
        self.readback.unmap();
        gpu.stats.dispatches += 1;
        Ok(result)
    }
}

// The nearest f32 alone is insufficient, particularly for distant world
// origins. Encode an enclosing pair of endpoints or an invalid sentinel.
fn bounds(v: f64) -> [u32; 2] {
    if !v.is_finite() || v.abs() >= 2f64.powi(50) {
        return [1f32.to_bits(), (-1f32).to_bits()];
    }
    if v.abs() < 2f64.powi(-94) {
        return [(-2f32.powi(-93)).to_bits(), 2f32.powi(-93).to_bits()];
    }
    let nearest = v as f32;
    [nearest.next_down().to_bits(), nearest.next_up().to_bits()]
}
fn values(words: &mut Vec<u32>, data: impl IntoIterator<Item = f64>) {
    for v in data {
        words.extend(bounds(v));
    }
}
fn header(count: usize) -> Vec<u32> {
    let mut words = vec![count as u32];
    let (a, b) = core::free_cosines();
    values(&mut words, [a, b, core::independent_cosine()]);
    words.resize(HEADER, 0);
    words
}
fn camera(
    view: &core::View,
    size: (u32, u32),
    intrinsics: [f64; 4],
    erp_parent: Option<u32>,
    scale: f64,
    offset: usize,
    id: usize,
) -> Vec<u32> {
    let mut words = Vec::with_capacity(CAMERA_WORDS);
    values(&mut words, view.rotation.into_iter().flatten());
    values(&mut words, view.center);
    values(&mut words, intrinsics);
    values(&mut words, [scale]);
    words.extend([
        size.0,
        size.1,
        offset as u32,
        id as u32,
        u32::from(erp_parent.is_some()),
        erp_parent.unwrap_or(0),
    ]);
    words
}
fn intrinsics(view: &core::View) -> [f64; 4] {
    let c = view.camera;
    [c.fx, c.fy, c.cx, c.cy]
}
fn pack_point(words: &mut Vec<u32>, point: &core::Gaussian) {
    values(words, point.position);
    values(words, point.axes.into_iter().flatten());
}
fn grid_word(grid: &core::Grid, i: usize) -> u32 {
    u32::from(grid.raw.as_raw()[i]) | if grid.valid[i] { 65536 } else { 0 }
}
struct Batches;
impl Batches {
    fn plan(
        gpu: &mut Gpu,
        indices: &[usize],
        sizes: &[(u32, u32)],
        scratch_bytes: u64,
        packed_depth: bool,
    ) -> Result<Vec<Vec<usize>>> {
        let mut groups = Vec::new();
        let mut bytes = Vec::new();
        let available = gpu
            .budget
            .checked_sub(scratch_bytes)
            .ok_or(Fallback::IncompatibleLimits)?;
        // Only one neighbour batch is resident. Reserve its upload staging as
        // well; the previous batch is dropped before allocating the next.
        let limit = (available / 2).min(gpu.binding_limit);
        for &i in indices {
            let (w, h) = sizes[i];
            if w == 0 || h == 0 || w > 1 << 20 || h > 1 << 20 {
                return Err(Fallback::IncompatibleLimits.into());
            }
            let pixels = u64::from(w) * u64::from(h);
            let size = if packed_depth {
                pixels.div_ceil(2) * 4
            } else {
                pixels * 4
            } + CAMERA_WORDS as u64 * 4;
            if size + HEADER as u64 * 4 > limit {
                return Err(Fallback::IncompatibleLimits.into());
            }
            if groups
                .last()
                .is_none_or(|v: &Vec<usize>| v.len() == MAX_VIEWS)
                || bytes.last().is_none_or(|b| *b + size > limit)
            {
                groups.push(Vec::new());
                bytes.push(HEADER as u64 * 4);
            }
            groups.last_mut().unwrap().push(i);
            *bytes.last_mut().unwrap() += size;
        }
        let peak = 2 * bytes.iter().copied().max().unwrap_or(0) + scratch_bytes;
        gpu.stats.peak_buffer_bytes = gpu.stats.peak_buffer_bytes.max(peak);
        Ok(groups)
    }
}

struct Streaming<'a> {
    gpu: &'a mut Gpu,
    scratch: Scratch,
    pipe: w::ComputePipeline,
    buffer: Option<w::Buffer>,
    tile: usize,
}
impl<'a> Streaming<'a> {
    fn new(gpu: &'a mut Gpu, vote: bool) -> Result<Self> {
        let tile = if vote { 4096 } else { TILE }
            .min((gpu.budget / 8 / if vote { 128 } else { 32 }) as usize)
            .max(1);
        let scratch = Scratch::new(
            gpu,
            tile,
            if vote {
                4 + tile * POINT_WORDS
            } else {
                4 + CAMERA_WORDS + tile
            },
        )?;
        let pipe = gpu.pipeline(if vote { "votes_main" } else { "free_main" })?;
        Ok(Self {
            gpu,
            scratch,
            pipe,
            buffer: None,
            tile,
        })
    }
    fn upload(&mut self, data: &[u32], count: usize) -> Result<()> {
        // Release the previous batch before allocating its replacement.
        self.buffer.take();
        self.buffer = Some(self.gpu.upload(data)?);
        self.gpu.stats.uploaded_views += count as u64;
        self.gpu.stats.uploaded_view_bytes += data.len() as u64 * 4;
        Ok(())
    }
}
impl schedule::Kernel for Streaming<'_> {
    fn batches(
        &mut self,
        ids: &[usize],
        sizes: &[(u32, u32)],
        votes: bool,
    ) -> Result<Vec<Vec<usize>>> {
        Batches::plan(self.gpu, ids, sizes, self.scratch.bytes, votes)
    }
    fn upload_free(
        &mut self,
        ids: &[usize],
        grids: &[Arc<core::Grid>],
        views: &[core::View],
        cal: &[core::Calibration],
    ) -> Result<()> {
        let mut data = header(ids.len());
        let mut offset = HEADER + CAMERA_WORDS * ids.len();
        for (&id, g) in ids.iter().zip(grids) {
            data.extend(camera(
                &views[id],
                g.raw.dimensions(),
                intrinsics(&views[id]),
                cal[id].erp_parent,
                cal[id].scale / 65535.,
                offset,
                id,
            ));
            offset += g.valid.len();
        }
        data.reserve(offset - data.len());
        for g in grids {
            data.extend((0..g.valid.len()).map(|k| grid_word(g, k)))
        }
        self.upload(&data, ids.len())
    }
    fn free(
        &mut self,
        ids: &[usize],
        grids: &[Arc<core::Grid>],
        views: &[core::View],
        cal: &[core::Calibration],
        t: schedule::FreeTarget,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let g = t.grid;
        let v = &views[t.id];
        let cos = core::free_cosines();
        let cam = camera(
            v,
            g.raw.dimensions(),
            intrinsics(v),
            cal[t.id].erp_parent,
            cal[t.id].scale,
            0,
            t.id,
        );
        for (batch, state) in t.state.chunks_mut(self.tile).enumerate() {
            let start = batch * self.tile;
            let n = state.len();
            if !(0..n).any(|k| state[k] != 255 && g.valid[start + k]) {
                continue;
            }
            let mut target = Vec::with_capacity(4 + CAMERA_WORDS + n);
            target.extend([n as u32, start as u32, t.mask, 0]);
            target.extend(&cam);
            target.extend((0..n).map(|k| {
                if state[k] == 255 {
                    0
                } else {
                    grid_word(g, start + k)
                }
            }));
            let hits = self.scratch.dispatch(
                self.gpu,
                &self.pipe,
                self.buffer.as_ref().unwrap(),
                &target,
                n,
                cancel,
            )?;
            for (k, [support, opposed, mut uncertain]) in hits.into_iter().enumerate() {
                let idx = start + k;
                if !g.valid[idx] || state[k] == 255 {
                    continue;
                }
                if !valid_masks([support, opposed, uncertain], ids.len())
                    || (support | opposed | uncertain) & !t.mask != 0
                    || opposed.count_ones() > 1
                {
                    return Err(error("Invalid geometry GPU classification masks"));
                }
                let evaluated = if opposed == 0 {
                    t.mask
                } else {
                    t.mask & (opposed | (opposed - 1))
                };
                self.gpu.stats.pairs += u64::from(evaluated.count_ones());
                if opposed != 0 {
                    state[k] = 255;
                    continue;
                }
                state[k] = (u32::from(state[k]) + support.count_ones()).min(2) as u8;
                while uncertain != 0 {
                    let slot = uncertain.trailing_zeros() as usize;
                    uncertain &= uncertain - 1;
                    self.gpu.stats.corrected_pairs += 1;
                    let id = ids[slot];
                    match core::free_pair(
                        v,
                        g,
                        cal[t.id],
                        &views[id],
                        &grids[slot],
                        cal[id],
                        idx,
                        cos,
                    ) {
                        core::FreeVote::Unknown => {}
                        core::FreeVote::Support => state[k] = (state[k] + 1).min(2),
                        core::FreeVote::Conflict => {
                            state[k] = 255;
                            break;
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn upload_depth(
        &mut self,
        ids: &[usize],
        maps: &[Arc<core::Depth>],
        views: &[core::View],
        cal: &[core::Calibration],
    ) -> Result<()> {
        let mut data = header(ids.len());
        let mut offset = HEADER + CAMERA_WORDS * ids.len();
        for (&id, d) in ids.iter().zip(maps) {
            let v = &views[id];
            let c = v.camera;
            let (w, h) = (d.width() as f64, d.height() as f64);
            data.extend(camera(
                v,
                d.dimensions(),
                [
                    c.fx * w / c.width as f64,
                    c.fy * h / c.height as f64,
                    c.cx * w / c.width as f64,
                    c.cy * h / c.height as f64,
                ],
                cal[id].erp_parent,
                cal[id].scale,
                offset,
                id,
            ));
            offset += d.len().div_ceil(2);
        }
        data.reserve(offset - data.len());
        for d in maps {
            data.extend(
                d.as_raw()
                    .chunks(2)
                    .map(|v| u32::from(v[0]) | (u32::from(*v.get(1).unwrap_or(&0)) << 16)),
            )
        }
        self.upload(&data, ids.len())
    }
    fn vote(
        &mut self,
        ids: &[usize],
        maps: &[Arc<core::Depth>],
        views: &[core::View],
        cal: &[core::Calibration],
        points: &[core::Gaussian],
        mask: u32,
        cancel: &CancellationToken,
    ) -> Result<Vec<[u32; 2]>> {
        let mut result = Vec::with_capacity(points.len());
        for points in points.chunks(self.tile) {
            let mut target = vec![points.len() as u32, 0, mask, 0];
            for p in points {
                pack_point(&mut target, p);
            }
            let hits = self.scratch.dispatch(
                self.gpu,
                &self.pipe,
                self.buffer.as_ref().unwrap(),
                &target,
                points.len(),
                cancel,
            )?;
            self.gpu.stats.pairs += points.len() as u64 * u64::from(mask.count_ones());
            for (p, [mut empty, mut surface, mut uncertain]) in points.iter().zip(hits) {
                if !valid_masks([empty, surface, uncertain], ids.len())
                    || (empty | surface | uncertain) & !mask != 0
                {
                    return Err(error("Invalid geometry GPU vote masks"));
                }
                while uncertain != 0 {
                    let j = uncertain.trailing_zeros() as usize;
                    uncertain &= uncertain - 1;
                    let id = ids[j];
                    self.gpu.stats.corrected_pairs += 1;
                    match core::classify(p, &views[id], &maps[j], cal[id]) {
                        core::Vote::Empty => empty |= 1 << j,
                        core::Vote::Surface => surface |= 1 << j,
                        core::Vote::Unknown => {}
                    }
                }
                result.push([empty, surface]);
            }
        }
        Ok(result)
    }
}

pub fn execute(
    request: &Request,
    cancel: &CancellationToken,
    progress: impl FnMut(u64, u64),
) -> Result<(Output, Stats)> {
    let start = Instant::now();
    let inputs = request.inputs()?;
    let mut gpu = Gpu::open(&request.device, request.budget_bytes)?;
    execute_on_device(request, inputs, &mut gpu, cancel, progress, start)
}

fn execute_on_device(
    request: &Request,
    inputs: job::Inputs,
    gpu: &mut Gpu,
    cancel: &CancellationToken,
    progress: impl FnMut(u64, u64),
    start: Instant,
) -> Result<(Output, Stats)> {
    gpu.stats = Stats::default();
    fs::create_dir(&inputs.output)?;
    let report = |stage: &str, current: usize, total: usize| {
        println!(
            "{}",
            serde_json::json!({"version":job::VERSION,"event":"geometryActivity","jobId":request.job_id,"stage":stage,"current":current,"total":total})
        )
    };
    let mut scene = inputs.scene();
    scene.activity = Some(&report);
    let mut stats = Stats::default();
    let output = match request.operation {
        Operation::FreeSpace => {
            schedule::free(
                &scene,
                &inputs.output,
                &mut Streaming::new(gpu, false)?,
                cancel,
                progress,
                &mut stats,
            )?;
            job::maps_output(&inputs)?
        }
        Operation::Votes { count, .. } => {
            let max = schedule::votes(
                &scene,
                inputs.source.as_ref().unwrap(),
                &inputs.output.join("votes.bin"),
                &mut Streaming::new(gpu, true)?,
                cancel,
                progress,
                &mut stats,
                schedule::GUARD_MAX,
            )?;
            job::votes_output(&inputs, count, max)?
        }
    };
    gpu.stats.plan_sha256 = stats.plan_sha256;
    gpu.stats.decoded_views = stats.decoded_views;
    gpu.stats.max_candidates = stats.max_candidates;
    gpu.stats.candidate_links = stats.candidate_links;
    gpu.stats.guard_pairs = stats.guard_pairs;
    gpu.stats.guard_vetoes = stats.guard_vetoes;
    gpu.stats.guard_unverified = stats.guard_unverified;
    gpu.check()?;
    core::cancelled(cancel)?;
    gpu.stats.elapsed_ms = start.elapsed().as_millis() as u64;
    Ok((output, std::mem::take(&mut gpu.stats)))
}

/// Capability checks use the same dispatch and receipt implementation as
/// normal jobs, but share the expensive short-lived device initialization.
/// This entry point is restricted to a bounded pair of isolated tiny jobs.
pub fn run_capability(free: &Path, votes: &Path) -> Result<()> {
    let free = Request::read(free)?;
    let votes = Request::read(votes)?;
    if !matches!(free.operation, Operation::FreeSpace)
        || !matches!(
            votes.operation,
            Operation::Votes {
                count: 1..=1024,
                ..
            }
        )
        || free.views.len() > 8
        || free.budget_bytes != job::MIN_BUDGET
        || free.budget_bytes != votes.budget_bytes
        || free.job_id == votes.job_id
        || free.device != votes.device
        || free.resource_manifest != votes.resource_manifest
        || free.resource_sha256 != votes.resource_sha256
        || free.project_root != votes.project_root
        || free.dataset_relative != votes.dataset_relative
        || free.policy != votes.policy
        || crate::identity(&free.views)? != crate::identity(&votes.views)?
        || free
            .views
            .iter()
            .any(|v| v.camera.width > 320 || v.camera.height > 320)
    {
        return Err(error("Invalid geometry capability request pair"));
    }
    free.verify_worker()?;
    let free_inputs = free.inputs()?;
    let vote_inputs = votes.inputs()?;
    let start = Instant::now();
    let mut gpu = Gpu::open(&free.device, free.budget_bytes)?;
    let cancel = CancellationToken::new();
    let (output, stats) = execute_on_device(
        &free,
        free_inputs,
        &mut gpu,
        &cancel,
        |a, b| free.progress(a, b),
        start,
    )?;
    free.seal(free.device.name.clone(), output, stats)?;
    let (output, stats) = execute_on_device(
        &votes,
        vote_inputs,
        &mut gpu,
        &cancel,
        |a, b| votes.progress(a, b),
        Instant::now(),
    )?;
    votes.seal(votes.device.name.clone(), output, stats)?;
    Ok(())
}

pub fn run(path: &Path) -> Result<()> {
    let request = Request::read(path)?;
    let result: Result<()> = (|| {
        request.verify_worker()?;
        let (output, stats) = execute(&request, &CancellationToken::new(), |a, b| {
            request.progress(a, b)
        })?;
        request.seal(request.device.name.clone(), output, stats)?;
        Ok(())
    })();
    if let Err(ref err) = result {
        if let Some(reason) = err.downcast_ref::<Fallback>() {
            eprintln!(
                "{}",
                serde_json::json!({"event":"geometryFallback","version":job::VERSION,"jobId":request.job_id,"reason":reason})
            );
        } else {
            let io = err.downcast_ref::<std::io::Error>().or_else(|| {
                match err.downcast_ref::<core::Error>() {
                    Some(core::Error::Io(io)) => Some(io),
                    _ => None,
                }
            });
            if let Some(code) = io.and_then(std::io::Error::raw_os_error) {
                eprintln!(
                    "{}",
                    serde_json::json!({"event":"geometryIoFailure","version":job::VERSION,"jobId":request.job_id,"osError":code})
                );
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shader_validates_without_graphics_device() {
        let module = w::naga::front::wgsl::parse_str(SHADER).unwrap();
        w::naga::valid::Validator::new(
            w::naga::valid::ValidationFlags::all(),
            w::naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
        assert_eq!(module.entry_points.len(), 3);
    }
    #[test]
    fn adapter_matching_does_not_fall_back_to_an_ordinal_or_wrong_backend() {
        let mut adapter = w::AdapterInfo::new(w::DeviceType::DiscreteGpu, w::Backend::Vulkan);
        adapter.name = "test GPU".into();
        adapter.vendor = 4318;
        adapter.device = 123;
        adapter.device_pci_bus_id = "0000:01:00.0".into();
        let mut binding = AdapterBinding {
            name: adapter.name.clone(),
            vendor_id: adapter.vendor,
            device_id: adapter.device,
            kind: "DiscreteGpu".into(),
            backend: "Vulkan".into(),
            pci_bus_id: Some(adapter.device_pci_bus_id.clone()),
            registry_id: None,
        };
        assert!(device_matches(&adapter, &binding));
        binding.registry_id = Some(123);
        assert!(!device_matches(&adapter, &binding));
        binding.registry_id = None;
        binding.pci_bus_id = Some("0000:02:00.0".into());
        assert!(!device_matches(&adapter, &binding));
        binding.pci_bus_id = None;
        assert!(device_matches(&adapter, &binding));
        binding.backend = "Dx12".into();
        assert!(!device_matches(&adapter, &binding));
    }
}
