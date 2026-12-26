attribute vec4 a,b;
uniform mat4 vp,model;
uniform vec3 sun,direct,clock;
uniform mediump vec3 sky;
varying mediump vec2 uv;
varying mediump vec2 tile;
varying mediump vec4 light;
void main(){
    vec4 p=model*vec4(a.xyz,1.);
    float d=mod(a.w,8.);
    vec3 n=d<2.?vec3(1.,0.,0.):(d<4.?vec3(0.,1.,0.):vec3(0.,0.,1.));
    n=normalize(mat3(model)*n)*(mod(d,2.)*2.-1.);
    if(clock.z<.5 && mod(floor(a.w/32.),2.)>.5){
        float t=clock.x*2.7+p.x*.042+p.z*.036;
        p.xz+=vec2(sin(t),cos(1.7*t))*b.y*.1;
    }
    gl_Position=vp*p;
    gl_Position.z=2.*gl_Position.z-gl_Position.w;
    float ao=.7+.10*mod(floor(a.w/8.),4.);
    float lum=max(max(mod(b.w,16.),floor(b.w/16.))/15.,.07);
    float ndl=max(dot(n,sun),0.);
    float shade=d<2.?.75:(d<3.?.45:(d<4.?1.:.85));
    vec3 ambient=sky*(.25+.4*lum)+vec3(.04,.05,.02);
    vec3 diffuse=direct*shade*step(.001,ndl)*(.4*ndl+.6);
    float fog=clamp(2.*gl_Position.w/max(1.,clock.y)-1.,0.,1.);
    light=vec4(sqrt(ao*(ambient+diffuse)),fog);
    uv=b.xy;
    tile=vec2(mod(b.z,16.),floor(b.z/16.))*8.;
    if(clock.z>.5)light=vec4(sqrt(b.xyz/255.),-1.);
}
