precision mediump float;
uniform sampler2D atlas;
varying mediump vec2 uv;
varying mediump vec4 bounds;
varying lowp vec4 tint;
void main(){
    vec2 p=bounds.z<0.
        ?clamp(uv,bounds.xy+.5,bounds.xy+abs(bounds.zw)-.5)
        :floor(uv)+.5;
    gl_FragColor=texture2D(atlas,p/SIDE)*tint;
}
