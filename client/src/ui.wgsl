@group(0) @binding(0) var atlas:texture_2d<f32>;
@group(0) @binding(1) var bilinear:sampler;
struct Vertex {
    @builtin(position) position:vec4f,
    @location(0) uv:vec2f,
    @location(1) tint:vec4f,
    @location(2) @interpolate(flat) region:vec4f,
}
@vertex fn vertex(@builtin(vertex_index) n:u32,@location(0) rect:vec4f,@location(1) uv:vec4f,@location(2) tint:vec4f)->Vertex {
    let v=vec2f(f32(n&1u),f32(n>>1u));
    return Vertex(vec4f(rect.xy+v*rect.zw,0.0,1.0),uv.xy+v*abs(uv.zw),tint,uv);
}
fn pixel(in:Vertex)->vec4f {
    if in.region.z>=0. {return textureLoad(atlas,vec2i(in.uv),0)*in.tint;}
    let uv=clamp(in.uv,in.region.xy+0.5,in.region.xy+abs(in.region.zw)-0.5);
    return textureSampleLevel(atlas,bilinear,uv/vec2f(textureDimensions(atlas)),0.)*in.tint;
}
@fragment fn linear(in:Vertex)->@location(0) vec4f {
    let c=pixel(in);
    return vec4f(select(pow((c.rgb+0.055)/1.055,vec3f(2.4)),c.rgb/12.92,c.rgb<=vec3f(0.04045)),c.a);
}
@fragment fn srgb(in:Vertex)->@location(0) vec4f {
    return pixel(in);
}
