attribute vec2 a,coord;
attribute vec4 b,region;
varying mediump vec2 uv;
varying mediump vec4 bounds;
varying lowp vec4 tint;
void main(){
    gl_Position=vec4(a,0.,1.);
    uv=coord;
    bounds=region;
    tint=b;
}
