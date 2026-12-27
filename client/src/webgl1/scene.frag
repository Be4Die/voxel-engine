precision mediump float;
uniform vec4 sky;
uniform vec4 lamps[6], tints[6];
uniform float lamp_range;
varying mediump vec3 fog_ray;
uniform sampler2D atlas;
varying mediump vec2 uv;
varying mediump vec2 tile;
varying mediump vec4 light;
varying mediump vec4 normal_ao;
varying mediump vec3 flow;
varying mediump vec4 detail;
void main(){
    if(light.w<0.){
        gl_FragColor=vec4(light.rgb,1.);
        return;
    }
    vec2 sample_uv=(tile+mod(floor(uv),8.)+.5)/128.;
    vec4 texel=texture2D(atlas,sample_uv);
    float dist=length(fog_ray);
    bool glass=detail.x<0.;
    bool water=!glass && texel.a<.99;
    bool emissive=!water && texel.a<.999;
    if(glass){
        if(!gl_FrontFacing) discard;
        vec2 edge=abs(fract(uv*.125)-.5);
        float seam=smoothstep(.408,.472,max(edge.x,edge.y))*(1.-smoothstep(80.,225.,dist*light.w));
        float rim=pow(1.-clamp(abs(dot(fog_ray,detail.yzw))/max(dist,.001),0.,1.),3.);
        texel.a=min(.88,(emissive?.42:.16)+seam*.43+rim*.28);
    }else if(water){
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
            float d=dist*light.w;
            float distant=smoothstep(245.,500.,d);
            float ripple=1.-smoothstep(64.,420.,d);
            vec2 q=mix(detail.zw,floor(detail.zw*.25)*4.,distant)*(6.2831853/1024.);
            float current=sin(dot(q,vec2(2.,4.))+.32*t);
            float swell=sin(dot(q,vec2(12.,6.))+.57*t+1.25*current);
            float drift=cos(dot(q,vec2(15.,-23.))-.69*t+.82*swell+1.1*current);
            float chop=1.-smoothstep(900.,2450.,d);
            float wave=mix(current,.41*current+.31*swell+.28*drift,chop);
            float crest=0.;
            if(ripple>0.){
                crest=sin(dot(q,vec2(38.,17.))+t*1.63+2.1*swell)*ripple;
            }
            float depth=mix(smoothstep(0.,13.,detail.x),1.,distant);
            float foam=smoothstep(.70,.94,detail.y+.18*crest)*(1.-distant);
            vec3 slope=vec3(.035*swell,0.,.052*drift)*chop;
            float rim=1.-clamp(abs(dot(fog_ray,vec3(0.,1.,0.)+slope))/max(dist,.001),0.,1.);
            rim*=rim;
            vec3 c=mix(vec3(.076,.56,.58),vec3(.018,.232,.292),depth)+crest*.04;
            c+=texel.rgb*(.09*ripple)+vec3(.013,.025,.027)*wave;
            c=mix(c,sky.rgb*vec3(.72,.79,.84),.15+.53*rim+.036*wave);
            float alpha=mix(min(.93,.42+depth*.39+rim*.36+foam*.34),1.,distant);
            texel=vec4(mix(c,vec3(.72,.97,.94),foam*.86),alpha);
        }
    }
    // Use fragment positions: a single greedy floor quad can be
    // substantially wider than a whole light's radius.
    vec3 local=vec3(0.);
    if(dist*light.w<lamp_range){
        vec3 p=fog_ray*(light.w/64.);
        for(int i=0;i<6;i++){
            vec4 lamp=lamps[i];
            if(lamp.w<=0.)break;
            vec3 delta=lamp.xyz-p;
            float d2=dot(delta,delta);
            float r2=lamp.w*lamp.w;
            if(d2<r2){
                float s=sqrt(d2);
                float d=s*64.;
                float falloff=1.-d2/r2;
                float diffuse=.06+.94*max(0.,dot(normal_ao.xyz,delta/max(s,.001)));
                local+=tints[i].rgb*tints[i].a*diffuse*falloff*falloff/(1.+.026*d+.0016*d*d);
            }
        }
        local/=1.+.13*max(local.x,max(local.y,local.z));
    }
    vec3 rgb=texel.rgb*(light.rgb+normal_ao.w*local);
    if(emissive)rgb=max(rgb,texel.rgb);
    float aerial=.24*smoothstep(300.,3600.,dist*light.w);
    float fog=mix(aerial,1.,smoothstep(.47,.96,dist));
    if(sky.a>.5){
        rgb=mix(rgb*vec3(.57,.94,1.),vec3(.025,.31,.43),.15+.32*smoothstep(.01,.33,dist));
        fog=smoothstep(.06,.92,dist);
        if(water && flow.y>.5){
            fog=1.-(1.-fog)*smoothstep(.015,.23,abs(fog_ray.y)/max(dist,.001));
        }
    }
    rgb=mix(rgb,sky.rgb,fog);
    gl_FragColor=vec4(rgb,texel.a);
}
