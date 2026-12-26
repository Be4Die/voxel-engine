precision mediump float;
uniform vec3 sky;
uniform sampler2D atlas;
varying mediump vec2 uv;
varying mediump vec2 tile;
varying mediump vec4 light;
void main(){
    vec2 sample_uv=(tile+mod(floor(uv),8.)+.5)/128.;
    vec4 texel=texture2D(atlas,sample_uv);
    vec3 rgb=mix(texel.rgb*light.rgb,sky,light.w);
    gl_FragColor=light.w<0.?vec4(light.rgb,1.):vec4(rgb,texel.a);
}
