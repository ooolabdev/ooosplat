// Shared storage layout is defined in geometry_gpu.rs. No approximate votes:
// 0 = unknown, 1 = support/empty, 2 = conflict/surface, 3 = CPU correction.
// Intervals enclose the f64 reference; a predicate is accepted only when the
// entire interval has the same outcome. Avoid WGSL's undefined overflow/NaN
// cases by bounding operands *before* arithmetic. The bitcasts prevent
// contractions across the outward rounding steps.
@group(0) @binding(0) var<storage, read> neighbors: array<u32>;
@group(0) @binding(1) var<storage, read> targets: array<u32>;
@group(0) @binding(2) var<storage, read_write> results: array<u32>;

alias I = vec2<f32>;
struct V { x: I, y: I, z: I }
struct Mat { a: V, b: V, c: V }
struct Cam { r: Mat, center: V, fx: I, fy: I, cx: I, cy: I, scale: I, width: u32, height: u32, offset: u32, id: u32, erp: u32, parent: u32 }
const LIMIT: f32 = 1125899906842624.0; // 2^50: products/quotients stay finite.
const MIN_DIV: f32 = 8.881784197001252e-16; // 2^-50
const SMALL: f32 = 5.048709793414476e-29; // 2^-94, far above subnormals.
const BAD: I = I(1.0, -1.0);
const CAMERA_WORDS: u32 = 40u;
const HEADER: u32 = 8u;
const POINT_WORDS: u32 = 24u;

fn good(a: I) -> bool { return a.x <= a.y && a.x >= -LIMIT && a.y <= LIMIT; }
fn ex(a: f32) -> I { return I(a, a); }
// 16 ULPs cover native rounding (including relaxed WGSL division/sqrt),
// reference f64 rounding, and the subnormal/zero cases below.
fn down(a: f32) -> f32 {
    if abs(a) < SMALL { return -2.0 * SMALL; }
    let bits = bitcast<u32>(a);
    return bitcast<f32>(select(bits - 16u, bits + 16u, a < 0.0));
}
fn up(a: f32) -> f32 {
    if abs(a) < SMALL { return 2.0 * SMALL; }
    let bits = bitcast<u32>(a);
    return bitcast<f32>(select(bits + 16u, bits - 16u, a < 0.0));
}
fn widen(lo: f32, hi: f32) -> I {
    if lo < -LIMIT || hi > LIMIT || lo > hi { return BAD; }
    return I(down(lo), up(hi));
}
fn constant(v: f32) -> I { return widen(v, v); }
fn plus(a: I, b: I) -> I {
    if !good(a) || !good(b) { return BAD; }
    return widen(a.x + b.x, a.y + b.y);
}
fn neg(a: I) -> I { return I(-a.y, -a.x); }
fn minus(a: I, b: I) -> I { return plus(a, neg(b)); }
fn times(a: I, b: I) -> I {
    if !good(a) || !good(b) { return BAD; }
    let p = vec4f(a.x * b.x, a.x * b.y, a.y * b.x, a.y * b.y);
    return widen(min(min(p.x, p.y), min(p.z, p.w)), max(max(p.x, p.y), max(p.z, p.w)));
}
fn divided(a: I, b: I) -> I {
    if !good(a) || !good(b) || (b.x < MIN_DIV && b.y > -MIN_DIV) { return BAD; }
    let p = vec4f(a.x / b.x, a.x / b.y, a.y / b.x, a.y / b.y);
    return widen(min(min(p.x, p.y), min(p.z, p.w)), max(max(p.x, p.y), max(p.z, p.w)));
}
fn abs_i(a: I) -> I {
    if !good(a) { return BAD; }
    return I(select(min(abs(a.x), abs(a.y)), 0.0, a.x <= 0.0 && a.y >= 0.0), max(abs(a.x), abs(a.y)));
}
fn square(a: I) -> I {
    let b = abs_i(a);
    if !good(b) { return BAD; }
    let c = widen(b.x * b.x, b.y * b.y);
    if !good(c) { return BAD; }
    return I(max(0.0, c.x), c.y);
}
fn root(a: I) -> I {
    if !good(a) || a.y < 0.0 { return BAD; }
    let b = widen(sqrt(max(0.0, a.x)), sqrt(max(0.0, a.y)));
    return I(max(0.0, b.x), b.y);
}
fn max_i(a: I, b: I) -> I {
    if !good(a) || !good(b) { return BAD; }
    return max(a, b);
}
// Three-valued strict/non-strict comparison: 1=true, 0=false, 2=uncertain.
fn lt(a: I, b: I) -> u32 {
    if !good(a) || !good(b) { return 2u; }
    if a.y < b.x { return 1u; }
    if a.x >= b.y { return 0u; }
    return 2u;
}
fn le(a: I, b: I) -> u32 {
    if !good(a) || !good(b) { return 2u; }
    if a.y <= b.x { return 1u; }
    if a.x > b.y { return 0u; }
    return 2u;
}
fn vadd(a: V, b: V) -> V { return V(plus(a.x,b.x), plus(a.y,b.y), plus(a.z,b.z)); }
fn vsub(a: V, b: V) -> V { return V(minus(a.x,b.x), minus(a.y,b.y), minus(a.z,b.z)); }
fn vmul(a: V, b: I) -> V { return V(times(a.x,b), times(a.y,b), times(a.z,b)); }
fn dot_i(a: V, b: V) -> I { return plus(plus(times(a.x,b.x),times(a.y,b.y)),times(a.z,b.z)); }
fn norm_i(a: V) -> I { return root(plus(plus(square(a.x),square(a.y)),square(a.z))); }
fn trans(m: Mat) -> Mat { return Mat(V(m.a.x,m.b.x,m.c.x),V(m.a.y,m.b.y,m.c.y),V(m.a.z,m.b.z,m.c.z)); }
fn mv(m: Mat, a: V) -> V { return V(dot_i(m.a,a),dot_i(m.b,a),dot_i(m.c,a)); }
fn ni(i: u32) -> I { return I(bitcast<f32>(neighbors[i]), bitcast<f32>(neighbors[i+1u])); }
fn ti(i: u32) -> I { return I(bitcast<f32>(targets[i]), bitcast<f32>(targets[i+1u])); }
fn nv(i: u32) -> V { return V(ni(i), ni(i+2u), ni(i+4u)); }
fn tv(i: u32) -> V { return V(ti(i), ti(i+2u), ti(i+4u)); }
fn ncam(i: u32) -> Cam {
    return Cam(Mat(nv(i),nv(i+6u),nv(i+12u)), nv(i+18u), ni(i+24u),ni(i+26u),ni(i+28u),ni(i+30u),ni(i+32u),neighbors[i+34u],neighbors[i+35u],neighbors[i+36u],neighbors[i+37u],neighbors[i+38u],neighbors[i+39u]);
}
fn tcam(i: u32) -> Cam {
    return Cam(Mat(tv(i),tv(i+6u),tv(i+12u)), tv(i+18u), ti(i+24u),ti(i+26u),ti(i+28u),ti(i+30u),ti(i+32u),targets[i+34u],targets[i+35u],targets[i+36u],targets[i+37u],targets[i+38u],targets[i+39u]);
}
fn project(c: Cam, p: V) -> vec4f {
    return vec4f(plus(times(divided(p.x,p.z),c.fx),c.cx),plus(times(divided(p.y,p.z),c.fy),c.cy));
}
// Pixel selection requires the *whole* interval in one pixel. Ties (including
// round_ties_even for free-space) go to the CPU rather than choosing a side.
fn pixel(p: I, size: u32) -> i32 {
    if !good(p) { return -2; }
    if p.y < 0.0 || p.x >= f32(size) { return -1; }
    if p.x < 0.0 || p.y >= f32(size) || floor(p.x) != floor(p.y) { return -2; }
    return i32(floor(p.x));
}
fn grid_pixel(p: I, size: u32) -> i32 {
    return pixel(plus(divided(minus(p,ex(0.5)),ex(4.0)),ex(0.5)),size);
}
// Non-overlapping positive ownership; use the f64 reference if the
// outward-rounded interval crosses the cube seam.
fn positive_owner(d: Cam, u: I, v: I) -> u32 {
    if d.erp==0u { return 1u; }
    let a=lt(max_i(abs_i(u),abs_i(v)),constant(0.999999999));
    return select(a,3u,a==2u);
}
fn free_pair_gpu(c: Cam, d: Cam, rayworld: V, world: V, x: I, y: I) -> u32 {
    if c.erp!=0u && d.erp!=0u && c.parent==d.parent { return 0u; }
    let delta = vsub(world,d.center);
    let p = mv(d.r,delta);
    let positive = lt(ex(0.0),p.z);
    if positive == 0u { return 0u; }
    if positive == 2u { return 3u; }
    let uv = project(d,p);
    let xx = grid_pixel(uv.xy,d.width);
    let yy = grid_pixel(uv.zw,d.height);
    if xx == -1 || yy == -1 { return 0u; }
    if xx < 0 || yy < 0 { return 3u; }
    let sample = neighbors[d.offset + u32(yy)*d.width + u32(xx)];
    if (sample & 65536u)==0u { return 0u; }
    let cos = divided(dot_i(rayworld,delta), max_i(times(norm_i(rayworld),norm_i(delta)),constant(1e-9)));
    let inside_a = lt(cos,ni(1u));
    let inside_b = lt(ni(3u),cos);
    if inside_a == 0u || inside_b == 0u { return 0u; }
    if inside_a == 2u || inside_b == 2u { return 3u; }
    let observed = times(ex(f32(sample & 65535u)),d.scale);
    let err = divided(abs_i(minus(observed,p.z)),max_i(p.z,constant(1e-9)));
    let conflict = lt(constant(0.08),err);
    if conflict == 1u { return 2u; }
    if conflict == 2u { return 3u; }
    let agree = le(err,constant(0.05));
    if agree == 0u { return 0u; }
    if agree == 2u { return 3u; }
    let back = mv(c.r,vadd(vmul(delta,divided(observed,p.z)),vsub(d.center,c.center)));
    let back_positive = lt(ex(0.0),back.z);
    if back_positive == 0u { return 0u; }
    if back_positive == 2u { return 3u; }
    let q = project(c,back);
    let distance = root(plus(square(minus(q.xy,x)),square(minus(q.zw,y))));
    let support = le(distance,ex(2.5));
    if support==1u { return positive_owner(d,divided(p.x,p.z),divided(p.y,p.z)); }
    return select(support,3u,support==2u);
}
@compute @workgroup_size(64)
fn free_main(@builtin(global_invocation_id) gid: vec3u) {
    let i=gid.x;
    if i>=targets[0] { return; }
    var votes=vec3u(0u);
    let c=tcam(4u);
    let sample=targets[4u+CAMERA_WORDS+i];
    if (sample&65536u)!=0u {
        let cell=targets[1]+i;
        let x=ex(4.0*f32(cell%c.width)+0.5);
        let y=ex(4.0*f32(cell/c.width)+0.5);
        let ray=V(divided(minus(x,c.cx),c.fx),divided(minus(y,c.cy),c.fy),ex(1.0));
        let rayworld=mv(trans(c.r),ray);
        let z=divided(times(ex(f32(sample&65535u)),c.scale),ex(65535.0));
        let world=vadd(c.center,vmul(rayworld,z));
        var remaining_mask=targets[2];
        while remaining_mask!=0u {
            let j=firstTrailingBit(remaining_mask); remaining_mask &= remaining_mask-1u;
            let d=ncam(HEADER+j*CAMERA_WORDS);
            if d.id==c.id { continue; }
            let v=free_pair_gpu(c,d,rayworld,world,x,y);
            if v==1u { votes.x |= 1u<<j; }
            if v==2u { votes.y |= 1u<<j; break; }
            if v==3u { votes.z |= 1u<<j; }
        }
    }
    results[i*3u]=votes.x; results[i*3u+1u]=votes.y; results[i*3u+2u]=votes.z;
}

// Culling computes the exact integer 3x3 depth extrema on the GPU. The ellipse below uses
// eigenvalues and the half-angle identity, avoiding low-accuracy WGSL atan2
// and trig. Ambiguous signs/degenerate eigenvalues/pixel boundaries are
// resolved by the original CPU sin_cos classifier.
fn depth_range(d: Cam, x: I, y: I) -> vec2u {
    let px=pixel(x,d.width); let py=pixel(y,d.height);
    if px==-1 || py==-1 { return vec2u(0u,65535u); }
    if px<0 || py<0 { return vec2u(65536u); }
    var lo=65535u;
    var hi=0u;
    for(var yy=max(0,py-1);yy<=min(i32(d.height)-1,py+1);yy++){
        for(var xx=max(0,px-1);xx<=min(i32(d.width)-1,px+1);xx++){
            let index=u32(yy)*d.width+u32(xx);
            let word=neighbors[d.offset+index/2u];
            let v=(word>>((index%2u)*16u))&65535u;
            lo=min(lo,v);
            hi=max(hi,v);
        }
    }
    return vec2u(lo,hi);
}
fn cull_pair_gpu(position: V, axes: Mat, d: Cam) -> u32 {
    let relative_position=vsub(position,d.center);
    let pz=dot_i(d.r.c,relative_position);
    let transposed=trans(axes);
    let rowz=mv(transposed,d.r.c);
    let halfz=times(ex(2.0),norm_i(rowz));
    let front=lt(constant(1e-6),minus(pz,halfz));
    if front==0u { return 0u; }
    if front==2u { return 3u; }
    // A point behind even the largest possible observed depth cannot vote.
    if lt(times(constant(1.1),d.scale),minus(pz,halfz))==1u { return 0u; }
    let u=divided(dot_i(d.r.a,relative_position),pz);
    let v=divided(dot_i(d.r.b,relative_position),pz);
    let middle_x=plus(times(u,d.fx),d.cx);
    let middle_y=plus(times(v,d.fy),d.cy);
    let center_range=depth_range(d,middle_x,middle_y);
    if center_range.x==0u || center_range.y==65535u { return 0u; }
    if center_range.x==65536u { return 3u; }
    let stable=le(ex(f32(center_range.y)),times(constant(1.05),ex(f32(center_range.x))));
    if stable==0u { return 0u; }
    if stable==2u { return 3u; }
    let dx=vmul(vsub(mv(transposed,d.r.a),vmul(rowz,u)),divided(d.fx,pz));
    let dy=vmul(vsub(mv(transposed,d.r.b),vmul(rowz,v)),divided(d.fy,pz));
    let xx=dot_i(dx,dx); let xy=dot_i(dx,dy); let yy=dot_i(dy,dy);
    let delta=minus(xx,yy);
    let gap=root(plus(square(delta),square(times(ex(2.0),xy))));
    let ratio=divided(delta,gap);
    if !good(ratio) || ratio.x< -1.0 || ratio.y>1.0 || (xy.x<=0.0 && xy.y>=0.0) || !good(xy) { return 3u; }
    let cos=root(times(ex(0.5),plus(ex(1.0),ratio)));
    let sin_abs=root(times(ex(0.5),minus(ex(1.0),ratio)));
    let sin=select(sin_abs,neg(sin_abs),xy.y<0.0);
    let major=times(ex(2.0),root(max_i(ex(0.0),times(ex(0.5),plus(plus(xx,yy),gap)))));
    let minor=times(ex(2.0),root(max_i(ex(0.0),times(ex(0.5),minus(plus(xx,yy),gap)))));
    // sample order and footprint match the reference's five neighborhoods.
    let a=times(cos,major); let b=times(sin,major);
    let c=neg(times(sin,minor)); let e=times(cos,minor);
    var ranges=array<vec2u,4>(
        depth_range(d,plus(middle_x,a),plus(middle_y,b)),
        depth_range(d,minus(middle_x,a),minus(middle_y,b)),
        depth_range(d,plus(middle_x,c),plus(middle_y,e)),
        depth_range(d,minus(middle_x,c),minus(middle_y,e))
    );
    var lo=center_range.x; var hi=center_range.y;
    for(var k=0u;k<4u;k++){
        let s=ranges[k];
        if s.x==65536u { return 3u; }
        lo=min(lo,s.x); hi=max(hi,s.y);
    }
    if lo==0u || hi==65535u { return 0u; }
    let reliable_depth=le(ex(f32(hi)),times(constant(1.05),ex(f32(lo))));
    if reliable_depth==0u { return 0u; }
    if reliable_depth==2u { return 3u; }
    let near=divided(times(ex(f32(lo)),d.scale),ex(65535.0));
    let far=divided(times(ex(f32(hi)),d.scale),ex(65535.0));
    let empty=lt(plus(pz,halfz),times(constant(0.9),near));
    if empty==1u { return positive_owner(d,u,v); }
    if empty==2u { return 3u; }
    let surface=le(minus(pz,halfz),times(constant(1.1),far));
    return select(surface*2u,3u,surface==2u);
}
@compute @workgroup_size(64)
fn votes_main(@builtin(global_invocation_id) gid: vec3u) {
    let i=gid.x;
    if i>=targets[0] { return; }
    let start=4u+i*POINT_WORDS;
    let position=tv(start);
    let axes=Mat(tv(start+6u),tv(start+12u),tv(start+18u));
    var votes=vec3u(0u);
    var remaining_mask=targets[2];
    while remaining_mask!=0u {
        let j=firstTrailingBit(remaining_mask); remaining_mask &= remaining_mask-1u;
        let v=cull_pair_gpu(position,axes,ncam(HEADER+j*CAMERA_WORDS));
        if v==1u { votes.x |= 1u<<j; }
        if v==2u { votes.y |= 1u<<j; }
        if v==3u { votes.z |= 1u<<j; }
    }
    results[i*3u]=votes.x; results[i*3u+1u]=votes.y; results[i*3u+2u]=votes.z;
}

fn independent_gpu(a: V, b: V) -> u32 {
    let denom=times(norm_i(a),norm_i(b));
    let positive=lt(ex(0.0),denom);
    if positive==0u { return 0u; }
    if positive==2u { return 2u; }
    return le(dot_i(a,b),times(ni(5u),denom));
}
@compute @workgroup_size(64)
fn independent_main(@builtin(global_invocation_id) gid: vec3u) {
    let i=gid.x;
    if i>=targets[0] { return; }
    let stride=targets[1];
    let start=4u+i*stride;
    let p=tv(start);
    var status=0u;
    // Keep the worst-case dispatch bounded. The host uses the exact CPU
    // reduction for unusually large view sets or ambiguous angle tests.
    for(var a=0u;a<neighbors[0];a++){
        if (targets[start+6u+a/32u] & (1u<<(a%32u)))==0u { continue; }
        let ray=vsub(nv(HEADER+a*6u),p);
        for(var b=0u;b<a;b++){
            if (targets[start+6u+b/32u] & (1u<<(b%32u)))==0u { continue; }
            let v=independent_gpu(ray,vsub(nv(HEADER+b*6u),p));
            if v==1u { results[i*3u]=1u; return; }
            status=max(status,v);
        }
    }
    results[i*3u]=status;
}
