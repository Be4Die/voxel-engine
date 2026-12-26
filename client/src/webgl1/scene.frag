precision mediump float;
uniform vec3 sky;
uniform sampler2D atlas;
varying mediump vec2 uv;
varying mediump vec2 tile;
varying mediump vec4 light;
varying mediump vec3 flow;
varying mediump vec4 detail;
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
            float crest=sin(detail.z+t*1.63)*.6+cos(detail.w-t*1.27)*.4;
            float depth=smoothstep(0.,13.,detail.x);
            float foam=smoothstep(.70,.94,detail.y+.18*crest);
            c=c*.14+mix(vec3(.076,.65,.63),vec3(.048,.25,.46),depth)+crest*.055;
            texel=vec4(mix(c,vec3(.72,.97,.94),foam*.86),min(.93,.42+depth*.39+foam*.34));
        }
    }
    vec3 rgb=mix(texel.rgb*light.rgb,sky,light.w);
    if(texel.a>.99 && texel.a<.999)rgb=max(rgb,texel.rgb);
    gl_FragColor=light.w<0.?vec4(light.rgb,1.):vec4(rgb,texel.a);
}
