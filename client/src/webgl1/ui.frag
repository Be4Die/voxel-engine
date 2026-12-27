#ifdef GL_FRAGMENT_PRECISION_HIGH
#define UI_PRECISION highp
#else
#define UI_PRECISION mediump
#endif
precision UI_PRECISION float;
uniform sampler2D atlas;
varying UI_PRECISION vec2 uv;
varying UI_PRECISION vec4 bounds;
varying lowp vec4 tint;
void main(){
    vec2 p=bounds.z<0.
        ?clamp(uv,bounds.xy+.5,bounds.xy+abs(bounds.zw)-.5)
        :floor(uv)+.5;
    gl_FragColor=texture2D(atlas,p/SIDE)*tint;
}
