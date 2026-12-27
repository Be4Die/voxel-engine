struct Frame {
    vp:mat4x4f,
    eye_time:vec4f,
    sun_fog:vec4f,
    sky:vec4f,
    display_sky:vec4f,
    sky_vp:mat4x4f,
    light_vp:mat4x4f,
    shadow:vec4f,
    ambient:vec4f,
    direct:vec4f,
    fog:vec4f,
    star:vec4f,
    lights:array<vec4f,24>,
    colors:array<vec4f,24>,
    grass_contact:vec4f,
};
@group(0) @binding(0) var<uniform> frame:Frame;
@group(0) @binding(1) var atlas:texture_2d<f32>;
@group(0) @binding(2) var atlas_sampler:sampler;
@group(1) @binding(0) var depth_map:texture_depth_2d;
@group(1) @binding(1) var depth_sampler:sampler_comparison;

const normals=array<vec3f,6>(vec3f(-1,0,0),vec3f(1,0,0),vec3f(0,-1,0),vec3f(0,1,0),vec3f(0,0,-1),vec3f(0,0,1));
struct Out{
    @builtin(position) clip:vec4f,
    @location(0) world:vec3f,
    @location(1) light:vec3f,
    @location(2) uv:vec2f,
    @location(3) @interpolate(flat) mat:u32,
    @location(4) normal:vec3f,
    @location(5) projected:vec3f,
    @location(6) detail:vec2f,
};
fn position(a:vec4u,b:vec4u,origin:vec3f,rot:mat3x3f)->vec3f{
    var p=origin.xyz+rot*vec3f(a.xyz);
    if ((a.w&128u)!=0u){
        let t=frame.eye_time.w;
        // Meet the flat, opaque water in the distant terrain mesh.
        let swell=sin(t*1.6+p.x*.118+p.z*.087)*.24+sin(p.z*.179-p.x*.063-t*1.14)*.135;
        p.y+=swell*(1.-smoothstep(210.,495.,distance(p,frame.eye_time.xyz)));
    }
    if ((a.w&32u)!=0u){
        let t=frame.eye_time.w;
        let center=origin.xz+vec2f(f32(b.x&15u),f32(b.x>>4u))*8.+4.;
        let h=select(7.,15.,(a.w&64u)!=0u);
        let stem=f32(b.y);
        let flex=min(stem/h,1.);
        let wx=sin(t*2.2+center.x*.15+center.y*.15)*1.1+sin(t*4.8+center.x*.5)*.3;
        let wz=cos(t*1.7+center.x*.12-center.y*.2)*1.1+cos(t*4.2+center.y*.4)*.3;
        var bend=vec2f(wx,wz)*flex*flex;
        let delta=center-frame.grass_contact.xz;
        let d=length(delta);
        if frame.grass_contact.w>0. && d<20. && abs(p.y-frame.grass_contact.y)<24. {
            let dir=select(vec2f(1.,0.),delta/max(d,.001),d>.001);
            bend+=dir*(6.*(1.-d/20.)*flex);
        }
        // Fold the whole blade near the lens, including the shadow pass.
        let eye=frame.eye_time.xyz;
        let dy=eye.y-(p.y-stem);
        let near=vec3f(eye.xz-center,dy-clamp(dy,0.,h));
        let rise=smoothstep(8.,16.,length(near));
        p+=vec3f(bend.x*rise,stem*(rise-1.),bend.y*rise);
    }
    return p;
}
@vertex fn shadow_vertex(@location(0) a:vec4u,@location(1) b:vec4u,@location(2) x:vec4f,@location(3) y:vec4f,@location(4) z:vec4f)->@builtin(position) vec4f{
    return frame.light_vp*vec4f(position(a,b,vec3f(x.w,y.w,z.w),mat3x3f(x.xyz,y.xyz,z.xyz)),1.);
}
@vertex fn vertex(@location(0) a:vec4u,@location(1) b:vec4u,@location(2) x:vec4f,@location(3) y:vec4f,@location(4) z:vec4f)->Out{
    let norm=a.w&7u;
    let rot=mat3x3f(x.xyz,y.xyz,z.xyz);
    let origin=vec3f(x.w,y.w,z.w);
    let p=position(a,b,origin,rot);
    let n=normalize(rot*normals[norm]);
    let ao=0.70+0.10*f32((a.w>>3u)&3u);
    let light=max(f32(b.w&15u),f32(b.w>>4u))/15.;
    let faces=array<f32,6>(.75,.75,.45,1.,.85,.85);
    var o:Out;
    o.clip=frame.vp*vec4f(p,1);
    o.light=vec3f(ao,max(light,0.07),faces[norm]);
    o.world=p;
    o.uv=vec2f(b.xy);
    o.mat=b.z;
    // With full sky light, the other nibble carries a material parameter.
    // On water this is optical depth. Corner AO encodes bank proximity.
    o.detail=vec2f(f32(b.w>>4u),1.-f32((a.w>>3u)&3u)/3.);
    // A standalone bit 6 marks static glass, independent of atlas IDs.
    if (a.w&224u)==64u { o.detail.x=-1.; }
    o.normal=n;
    // A normal offset in world texels follows map density even on devices
    // whose texture size limit clamps the requested quality.
    let slope=length(cross(n,frame.sun_fog.xyz));
    o.projected=(frame.light_vp*vec4f(p+n*(frame.shadow.y*.85*slope),1.)).xyz;
    return o;
}

fn filtered_shadow(q:vec3f,n:vec3f,dist:f32,ndl:f32)->f32{
    let range=frame.shadow.x;
    if dist>=range || q.z>1. || q.z<0. {return 1.;}
    let uv=q.xy*vec2f(.5,-.5)+vec2f(.5);
    let fade=smoothstep(.78*range,range,dist);
    let z=q.z-.28*frame.shadow.y*frame.shadow.z;
    let step=frame.shadow.w;
    if step==0. {
        return mix(textureSampleCompareLevel(depth_map,depth_sampler,uv,z),1.,fade);
    }
    // Four bilinear comparison taps cover a soft 3x3 neighbourhood. Correct
    // their depths along the receiver plane to avoid stripes in grazing light.
    let half=frame.shadow.y*.5*f32(textureDimensions(depth_map).x);
    let projected=(frame.light_vp*vec4f(n,0.)).xy;
    let slope=projected*vec2f(1.,-1.)*(2.*half*half*frame.shadow.z)/max(ndl,.001);
    var shadow=0.;
    for(var x=-1;x<=1;x+=2){
        for(var y=-1;y<=1;y+=2){
            let offset=vec2f(f32(x),f32(y))*step;
            shadow+=textureSampleCompareLevel(depth_map,depth_sampler,uv+offset,z+dot(offset,slope));
        }
    }
    return mix(shadow*.25,1.,fade);
}
fn scattering(world:vec3f,dir:vec3f,dist:f32,shadow:f32,pixel:vec2f)->vec3f{
    let sun=frame.sun_fog.xyz;
    let shaft=shadow*sun.y*smoothstep(12.,80.,dist);
    if shaft<.005 || frame.direct.a<.01 || frame.fog.x<=0.{return vec3f(0.);}
    let cosine=clamp(dot(dir,sun),-1.,1.);
    let g=frame.fog.w;
    let den=1.+g*g-2.*g*cosine;
    let mie=(1.-g*g)/(12.56637061*den*sqrt(den));
    let rayleigh=.0596831*(1.+cosine*cosine);
    let height=(world.y+frame.eye_time.y)*.5;
    let density=frame.fog.x*exp(-max(height-frame.fog.z,0.)*frame.fog.y);
    let haze=1.-exp(-dist*density);
    let dither=fract(52.9829189*fract(dot(pixel,vec2f(.06711056,.00583715))))*.002-.001;
    return frame.direct.rgb*max(0.,mix(rayleigh,mie,.75)*haze*frame.direct.a*.4*shaft+dither);
}
@fragment fn fragment(in:Out,@builtin(front_facing) front:bool)->@location(0) vec4f{
    let rel=frame.eye_time.xyz-in.world;
    let dist=length(rel);
    let view=rel/max(0.001,dist);
    let uv=vec2i(floor(in.uv))%vec2i(8);
    let base=vec2i(i32(in.mat%16u),i32(in.mat/16u))*8;
    // Differentiate before wrapping the UV. Derivatives of wrapped texels
    // would select a blurry mip at every eight-voxel block boundary.
    let st=(vec2f(base+uv)+vec2f(.5))/128.;
    let grad=in.uv/128.;
    var c=textureSampleGrad(atlas,atlas_sampler,st,dpdx(grad),dpdy(grad));
    let sun=frame.sun_fog.xyz;
    var n=normalize(in.normal);
    let glass=in.detail.x<0.;
    let water=!glass && c.a<.99;
    let emissive=!water && c.a<.999;
    var gleam=vec3f(0.);
    if glass {
        // Draw only the front pane. Its rim remains visible at grazing angles.
        if !front { discard; }
        let edge=abs(fract(in.uv*.125)-.5);
        let seam=smoothstep(.408,.472,max(edge.x,edge.y))*(1.-smoothstep(80.,225.,dist));
        let rim=pow(1.-clamp(abs(dot(n,view)),0.,1.),3.);
        let opacity=select(.16,.42,emissive)+seam*.43+rim*.28;
        c=vec4f(c.rgb,min(.88,opacity));
        gleam=frame.display_sky.rgb*(.18+.41*rim);
    }else if water{
        let t=frame.eye_time.w;
        // World space ripples meet along the edges of independently meshed chunks.
        let p=floor(in.world.xz*2.)*.5;
        if abs(n.y)<.5{
            // Above water, the far wall would blend over the surface in chunk draw order.
            if !front && frame.sky.w<.5 { discard; }
            // Sample falling ribbons in world space so they continue
            // down cliffs across independently oriented block faces.
            let lane=dot(p,vec2f(1.,1.));
            let fall=in.world.y+t*25.;
            let current=sin(lane*1.41+sin(fall*.14+lane*.32)*.65);
            let strip=smoothstep(.57,.98,current);
            let air=smoothstep(.24,.94,sin(fall*.39+lane*2.7)+sin(fall*.21-lane*.52)*.5);
            let froth=strip*(.12+.78*air);
            let tint=mix(vec3f(.062,.35,.58),vec3f(.18,.73,.82),.54+.35*current);
            c=vec4f(mix(tint,vec3f(.86,1.,1.),froth),.59+froth*.4);
            gleam=vec3f(.13,.25,.29)*(froth+.13);
        }else{
            let distant=smoothstep(245.,500.,dist);
            let depth=mix(smoothstep(0.,13.,in.detail.x),1.,distant);
            let detail=1.-smoothstep(64.,420.,dist);
            // Broad swells remain visible beyond the short ripples. Use
            // world coordinates so both mesh resolutions reflect the same sky.
            let q=mix(p,floor(p*.25)*4.,distant);
            let current=sin(dot(q,vec2f(.012,.025))+.32*t);
            let swell=sin(dot(q,vec2f(.071,.036))+.57*t+1.25*current);
            let drift=cos(dot(q,vec2f(.094,-.143))-.69*t+.82*swell+1.1*current);
            let chop=1.-smoothstep(900.,2450.,dist);
            let wave=mix(current,.41*current+.31*swell+.28*drift,chop);
            var slope=vec3f(.035*swell,0.,.052*drift)*chop;
            var crest=0.;
            if detail>0. {
                // Bend the two short waves around slower swells so their
                // intersections cannot form a repeating grid of highlights.
                let primary=sin(dot(p,vec2f(.231,.107))+t*1.63+2.1*swell);
                let crosswave=cos(dot(p,vec2f(.118,-.403))-t*1.27+2.6*drift);
                crest=(primary*.48+crosswave*.28+swell*.24)*detail;
                slope+=vec3f(.09*primary,0.,.102*crosswave)*detail;
            }
            n=normalize(n+slope);
            let spec=pow(max(0.,dot(reflect(-sun,n),view)),mix(32.,95.,detail));
            let fleck=smoothstep(.89,.99,crest)*.09;
            gleam=vec3f(spec*mix(.12,.38,detail)+fleck)*frame.direct.a;
            let coast=smoothstep(.70,.94,in.detail.y+.18*crest)*(1.-distant);
            let rim=pow(1.-clamp(abs(dot(n,view)),0.,1.),2.);
            let surface=mix(vec3f(.076,.56,.58),vec3f(.018,.232,.292),depth);
            let reflected=frame.display_sky.rgb*vec3f(.72,.79,.84);
            let pigment=surface+c.rgb*(.09*detail)+crest*.04+vec3f(.013,.025,.027)*wave;
            let tint=mix(pigment,reflected,.15+.53*rim+.036*wave);
            let alpha=mix(min(.93,.39+depth*.39+rim*.36+coast*.34),1.,distant);
            c=vec4f(mix(tint,vec3f(.72,.97,.94),coast*.86),alpha);
        }
    }else if in.detail.x==1.{
        // Shallow steps at tile edges retain the block grid on greedy quads.
        let tex=fract(in.uv*.125);
        let bevel=smoothstep(vec2f(.02),vec2f(.08),tex);
        let seam=smoothstep(vec2f(.91),vec2f(.99),tex);
        let fade=1.-smoothstep(80.,225.,dist);
        c=vec4f(c.rgb*(1.+fade*(.085*(2.-bevel.x-bevel.y)-.14*(seam.x+seam.y))),c.a);
    }
    let sky=frame.display_sky.rgb;
    let ndl=dot(n,sun);
    var shadow=0.;
    var direct=vec3f(0.);
    if ndl>.001{
        shadow=filtered_shadow(in.projected,n,dist,ndl);
        let intensity=mix(select(.12,.60,water),1.,smoothstep(0.,1.,shadow));
        direct=frame.direct.rgb*(in.light.z*(ndl*.4+.6)*intensity*frame.direct.a);
    }
    let ambient=sky*(in.light.y*.4+.25);
    let gtao=mix(.85,1.,n.y*.5+.5);
    let ao=select(in.light.x*gtao,max(in.light.x,.85),water);
    let ground=vec3f(.25,.35,.15);
    let bounce=sky*.08*max(n.y,0.)+ground*(1.-abs(n.y))*.15+c.rgb*ground*(1.-shadow)*.25;
    let indirect=select(bounce*(in.light.y*.5+.5),vec3f(0.),water);
    var local=vec3f(0.);
    if dist<frame.ambient.w {
        for(var i=0u;i<u32(frame.star.w);i++){
            let lamp=frame.lights[i];
            let delta=lamp.xyz-in.world;
            let d2=dot(delta,delta);
            let falloff=1.-d2*lamp.w;
            if falloff>0. {
                let d=sqrt(d2);
                let diffuse=.06+.94*max(0.,dot(n,delta/max(d,.001)));
                local+=frame.colors[i].rgb*diffuse*falloff*falloff/(1.+.026*d+.0016*d2);
            }
        }
        local/=1.+.13*max(local.x,max(local.y,local.z));
    }
    var rgb=c.rgb*(direct+ambient+indirect+local)*ao+gleam*(.12+.88*shadow);
    // Atlas alpha 254 is reserved for self-lit, opaque effects.
    if emissive { rgb=max(rgb,c.rgb); }
    // Measure the optical path from the lens. Projected depth would move
    // the fog across the landscape on every camera turn.
    let range=dist/frame.sun_fog.w;
    // Keep atmospheric perspective as the view radius grows. A small
    // physical-distance term separates ridgelines even at maximum range.
    let aerial=.24*smoothstep(300.,3600.,dist);
    var fog=mix(aerial,1.,smoothstep(.47,.96,range));
    if frame.sky.w>.5 {
        fog=smoothstep(.06,.92,range);
        // Just below the surface the entire far fade can project into one
        // scanline. Soften the underside at grazing angles as well.
        if water && abs(in.normal.y)>.5 {
            fog=1.-(1.-fog)*smoothstep(.015,.23,abs(view.y));
        }
        let q=in.world.xz+in.world.y*vec2f(.23,.18);
        let t=frame.eye_time.w;
        let caustic=abs(sin(q.x*.38+cos(q.y*.22+t))+sin(q.y*.34+t*.84+cos(q.x*.25-t)));
        let bands=(1.-smoothstep(0.,.19,caustic))*max(n.y,0.);
        rgb=rgb*vec3f(.57,.94,1.)+c.rgb*vec3f(.12,.33,.32)*bands*frame.direct.a;
        let shaft=sin(dot(q,vec2f(.12,.052))+t*.52);
        let haze=vec3f(.025,.31,.43)+vec3f(.04,.12,.1)*shaft;
        rgb=mix(rgb,haze,.15+.32*smoothstep(5.,125.,dist));
    }else{
        rgb+=scattering(in.world,-view,dist,shadow,in.clip.xy);
    }
    // Fade all lighting (including caustics, shafts and emissive materials)
    // to the actual clear colour before the projection clips any geometry.
    // Material swatches and the lighting presets are display RGB. Decode
    // once, after shading, before writing the linear color to the sRGB view.
    let color=max(vec3f(0.),mix(rgb,sky,fog));
    let linear=select(color/12.92,pow((color+.055)/1.055,vec3f(2.4)),color>vec3f(.04045));
    return vec4f(linear,c.a);
}

struct SkyOut {
    @builtin(position) clip:vec4f,
    @location(0) color:vec4f,
};
@vertex fn sky_vertex(@location(0) a:vec4u,@location(1) color:vec4f,@location(2) x:vec4f,@location(3) y:vec4f,@location(4) z:vec4f,@location(5) origin:vec4f)->SkyOut{
    var o:SkyOut;
    let p=(mat4x4f(x,y,z,origin)*vec4f(vec3f(a.xyz),1.)).xyz;
    if origin.w>.5{
        o.clip=frame.sky_vp*vec4f(frame.eye_time.xyz+p,1.);
        o.color=color;
    }else{
        o.clip=frame.sky_vp*vec4f(p,1.);
        let n=normals[a.w&7u];
        let sky=frame.display_sky.rgb;
        let lum=dot(sky,vec3f(.299,.587,.114));
        let day=clamp((lum-.08)/.30,0.,1.);
        let albedo=mix(.75*sky+.9*frame.ambient.rgb,vec3f(1.),day);
        let shade=select(.9,select(.78,1.,n.y>0.),n.y!=0.)*mix(.88,1.,clamp(f32(a.y)/64.,0.,1.));
        let diffuse=frame.direct.rgb*(frame.direct.a*max(dot(n,frame.sun_fog.xyz),0.));
        let daylight=albedo*(shade*.85+diffuse*.25+sky*.10);
        let night=albedo*((1.2*frame.ambient.rgb+.4*sky)*shade+diffuse*.5);
        let rgb=mix(night,daylight,day);
        o.color=vec4f(mix(frame.sky.rgb,rgb*rgb,clamp((3600.-o.clip.w)/1600.,0.,1.)),1.);
    }
    return o;
}
@fragment fn paint_sky(in:SkyOut)->@location(0) vec4f{return in.color;}
@vertex fn cloud_shadow(@location(0) a:vec4u,@location(5) origin:vec4f)->@builtin(position) vec4f{
    return frame.light_vp*vec4f(origin.xyz+vec3f(a.xyz),1.);
}
struct SpriteOut{
    @builtin(position) clip:vec4f,
    @location(0) color:vec4f,
    @location(1) uv:vec2f,
};
@vertex fn sprite(@builtin(vertex_index) vertex_id:u32,@location(0) pos:vec4f,@location(1) color:vec4f,@location(2) twinkle:vec2f)->SpriteOut{
    let corners=array<vec2f,6>(vec2f(-1,-1),vec2f(1,-1),vec2f(1,1),vec2f(-1,-1),vec2f(1,1),vec2f(-1,1));
    let corner=corners[vertex_id];
    var o:SpriteOut;
    var center=pos.xyz;
    o.color=color;
    o.uv=corner;
    if twinkle.x>0. {
        let c=frame.star.y;
        let s=frame.star.z;
        center=vec3f(pos.x*c+pos.z*s,pos.y,-pos.x*s+pos.z*c);
        let pulse=.65+.35*sin(frame.eye_time.w*twinkle.x+twinkle.y);
        o.color=vec4f(color.rgb*pulse,color.a*frame.star.x*(.8+.2*pulse));
        o.uv=vec2f(0.);
    }
    let right=normalize(vec3f(-center.z,0.,center.x));
    let up=cross(right,normalize(center));
    o.clip=frame.sky_vp*vec4f(frame.eye_time.xyz+center+(right*corner.x+up*corner.y)*pos.w,1.);
    return o;
}
@fragment fn glow(in:SpriteOut)->@location(0) vec4f{
    let d=length(in.uv);
    let a=max(0.,1.-d*d)*exp(-d*2.5);
    return vec4f(in.color.rgb,in.color.a*a);
}

@fragment fn lines(in:Out)->@location(0) vec4f{
    return vec4f(vec3f(in.uv,f32(in.mat))/255.,1.);
}
