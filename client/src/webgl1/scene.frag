precision mediump float;
uniform vec4 sky;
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
            if(!gl_FrontFacing && sky.a<.5) discard;
            float lane=floor(flow.z*2.)*.5*(6.2831853/128.);
            float fall=detail.z*(6.2831853/128.);
            float current=sin(lane*29.+sin(fall*3.+lane*7.)*.65);
            float air=smoothstep(.24,.94,sin(fall*8.+lane*55.)+sin(fall*4.-lane*11.)*.5);
            float froth=smoothstep(.57,.98,current)*(.12+.78*air);
            vec3 tint=mix(vec3(.062,.35,.58),vec3(.18,.73,.82),.54+.35*current);
            texel=vec4(mix(tint,vec3(.86,1.,1.),froth),.59+froth*.4);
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
    vec3 rgb=mix(texel.rgb*light.rgb,sky.rgb,light.w);
    if(texel.a>.99 && texel.a<.999)rgb=max(rgb,texel.rgb);
    gl_FragColor=light.w<0.?vec4(light.rgb,1.):vec4(rgb,texel.a);
}
