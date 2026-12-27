attribute vec4 a,b;
uniform mat4 vp,model;
uniform vec3 sun,direct,clock,eye;
uniform vec4 grass_contact;
uniform mediump vec4 sky;
varying mediump vec2 uv;
varying mediump vec2 tile;
varying mediump vec4 light;
varying mediump vec3 flow;
varying mediump vec4 detail;
void main(){
    vec4 p=model*vec4(a.xyz,1.);
    float d=mod(a.w,8.);
    vec3 n=d<2.?vec3(1.,0.,0.):(d<4.?vec3(0.,1.,0.):vec3(0.,0.,1.));
    n=normalize(mat3(model)*n)*(mod(d,2.)*2.-1.);
    if(clock.z<.5 && mod(floor(a.w/32.),2.)>.5){
        vec2 center=model[3].xz+vec2(mod(b.x,16.),floor(b.x/16.))*8.+4.;
        float h=a.w>=64.?15.:7.;
        float flex=min(b.y/h,1.);
        float t=clock.x;
        vec2 wind=vec2(sin(t*2.2+center.x*.15+center.y*.15)*1.1+sin(t*4.8+center.x*.5)*.3,
                       cos(t*1.7+center.x*.12-center.y*.2)*1.1+cos(t*4.2+center.y*.4)*.3);
        vec2 bend=wind*flex*flex;
        vec2 delta=center-grass_contact.xz;
        float d=length(delta);
        if(grass_contact.w>0. && d<20. && abs(p.y-grass_contact.y)<24.){
            vec2 dir=d>.001?delta/d:vec2(1.,0.);
            bend+=dir*(6.*(1.-d/20.)*flex);
        }
        float dy=eye.y-(p.y-b.y);
        float rise=smoothstep(8.,16.,length(vec3(eye.xz-center,dy-clamp(dy,0.,h))));
        p.xz+=bend*rise;
        p.y+=b.y*(rise-1.);
    }
    if(clock.z<.5 && a.w>=128.) p.y+=sin(clock.x*1.6+p.x*.118+p.z*.087)*.24+sin(p.z*.179-p.x*.063-clock.x*1.14)*.135;
    flow=vec3(mod(clock.x,1000.),abs(n.y),mod((p.x+p.z)*.35,6.2831853));
    gl_Position=vp*p;
    gl_Position.z=2.*gl_Position.z-gl_Position.w;
    float ao=.7+.10*mod(floor(a.w/8.),4.);
    detail=vec4(floor(b.w/16.),(1.-ao)/.3,mod(vec2(dot(p.xz,vec2(.231,.107)),dot(p.xz,vec2(.118,-.403))),128.*6.2831853));
    if(abs(n.y)<.5){
        // Wrap the origin, not individual vertices across a tile boundary.
        // The fragment harmonics repeat every 128 world units.
        flow.z=mod(model[3].x+model[3].z,128.)+a.x+a.z;
        detail.z=mod(model[3].y+clock.x*25.,128.)+a.y;
    }
    float lum=max(max(mod(b.w,16.),floor(b.w/16.))/15.,.07);
    float ndl=max(dot(n,sun),0.);
    float shade=d<2.?.75:(d<3.?.45:(d<4.?1.:.85));
    vec3 ambient=sky.rgb*(.25+.4*lum);
    vec3 diffuse=direct*shade*step(.001,ndl)*(.4*ndl+.6);
    float fog=clamp(2.*gl_Position.w/max(1.,clock.y)-1.,0.,1.);
    light=vec4(ao*(ambient+diffuse+sky.rgb*.08*max(n.y,0.)+vec3(.25,.35,.15)*(1.-abs(n.y))*.15),fog);
    uv=b.xy;
    tile=vec2(mod(b.z,16.),floor(b.z/16.))*8.;
    if(clock.z>.5)light=vec4(sqrt(b.xyz/255.),-1.);
}
