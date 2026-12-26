precision mediump float;
uniform vec3 sky;
uniform sampler2D atlas;
varying mediump vec2 uv;
varying mediump vec2 tile;
varying mediump vec4 light;
varying mediump vec3 flow;
void main(){
    vec2 sample_uv=(tile+mod(floor(uv),8.)+.5)/128.;
    vec4 texel=texture2D(atlas,sample_uv);
    if(texel.a<.99 && light.w>=0.){
        vec2 st=uv*.125;
        float t=flow.x;
        if(flow.y<.5){
            vec2 side=fract(st+vec2(0.,t*1.3));
            texel=vec4(texture2D(atlas,(tile+floor(side*8.)+.5)/128.).rgb+sin(side.x*6.28+t*3.)*.05,.72);
        }else{
            vec2 a=floor(fract(st+vec2(.08,.05)*t)*8.);
            vec2 b=floor(fract(st*1.15-vec2(.05,.08)*t)*8.);
            vec3 c=(texture2D(atlas,(tile+a+.5)/128.).rgb+texture2D(atlas,(tile+b+.5)/128.).rgb)*.5;
            texel=vec4(c+sin(flow.z+t*2.2)*.04,.65);
        }
    }
    vec3 rgb=mix(texel.rgb*light.rgb,sky,light.w);
    gl_FragColor=light.w<0.?vec4(light.rgb,1.):vec4(rgb,texel.a);
}
