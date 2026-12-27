#ifdef GL_FRAGMENT_PRECISION_HIGH
#define UI_PRECISION highp
#else
#define UI_PRECISION mediump
#endif
attribute vec2 a,coord;
attribute vec4 b,region;
varying UI_PRECISION vec2 uv;
varying UI_PRECISION vec4 bounds;
varying lowp vec4 tint;
void main(){
    gl_Position=vec4(a,0.,1.);
    uv=coord;
    bounds=region;
    tint=b;
}
