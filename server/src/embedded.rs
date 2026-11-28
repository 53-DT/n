//! Random-access Matroska subtitle reader. Supports indexed text subtitle tracks.
use crate::backend::Backend;
use crate::util::{err, R};
use serde_json::{json, Value};
use std::io::Read;
use std::sync::Arc;

const EBML: u64 = 0x1a45dfa3;
const SEGMENT: u64 = 0x18538067;
const TRACKS: u64 = 0x1654ae6b;
const TRACK_ENTRY: u64 = 0xae;
const CLUSTER: u64 = 0x1f43b675;
const CUES: u64 = 0x1c53bb6b;

#[derive(Clone, Copy)]
struct H { id:u64, data:u64, end:u64, size:u64, hdr:u64 }

fn vint(b:&[u8], off:usize, keep:bool)->Option<(u64,usize)> {
    let f=*b.get(off)?;
    let mut n=1usize;
    while n<=8 && f & (0x80 >> (n-1)) == 0 { n+=1; }
    if n>8 || off+n>b.len(){return None}
    let mut v=if keep { f as u64 } else { (f & (0xff >> n)) as u64 };
    for i in 1..n { v=(v<<8)|b[off+i] as u64; }
    Some((v,n))
}
fn head(b:&[u8], off:usize)->Option<H>{
    let (id,il)=vint(b,off,true)?;
    let (sz,sl)=vint(b,off+il,false)?;
    let unknown=sz == ((1u64 << (7*sl))-1);
    let data=off+il+sl;
    let size=if unknown {u64::MAX} else {sz};
    Some(H{id,data:data as u64,end:if unknown {u64::MAX}else{data as u64+sz},size,hdr:(il+sl) as u64})
}
fn uint(b:&[u8], h:H)->u64 { let mut v=0; for x in &b[h.data as usize..h.end as usize] {v=(v<<8)|*x as u64;} v }
fn text(b:&[u8],h:H)->String { String::from_utf8_lossy(&b[h.data as usize..h.end as usize]).trim_end_matches('\0').to_string() }
fn children<F:FnMut(H)>(b:&[u8], start:u64,end:u64, mut f:F) {
    let mut p=start as usize; let z=(end as usize).min(b.len());
    while p<z { let h=match head(b,p){Some(x)=>x,None=>break}; if h.end==u64::MAX || h.end as usize>z || h.end<=p as u64 {break;} f(h); p=h.end as usize; }
}
fn read_at(be:&Arc<dyn Backend>,p:&str,pos:u64,len:u64)->R<Vec<u8>>{
    let mut r=be.read(p,pos,Some(pos.saturating_add(len).saturating_sub(1)))?;
    let mut v=Vec::with_capacity(len.min(1024*1024) as usize);
    r.read_to_end(&mut v).map_err(|e|err("EIO",e.to_string()))?;
    Ok(v)
}
fn info(be:&Arc<dyn Backend>,p:&str)->R<(u64,u64,u64,Vec<Value>)>{
    let st=be.stat(p)?;
    if st.is_directory{return Err(err("EINVAL","Is a folder"));}
    let b=read_at(be,p,0,st.size.min(1024*1024))?;
    let e=head(&b,0).ok_or_else(||err("EINVAL","Not a Matroska file"))?;
    if e.id!=EBML{return Err(err("EINVAL","Not a Matroska file"));}
    let seg=head(&b,e.end as usize).ok_or_else(||err("EINVAL","Invalid Matroska segment"))?;
    if seg.id!=SEGMENT{return Err(err("EINVAL","Not a Matroska file"));}
    let segment_start=seg.data;
    let mut tracks=Vec::new();
    let mut cues=0u64;
    let mut scale=1_000_000u64;

    // SeekHead entries contain absolute-to-Segment offsets for Cues, which
    // are commonly written after all Clusters near the end of the file.
    children(&b,seg.data,(seg.end.min(b.len() as u64)),|top|{
        if top.id==TRACKS {
            children(&b,top.data,top.end,|te|{
                if te.id!=TRACK_ENTRY{return;}
                let mut n=0; let mut typ=0; let mut codec=String::new(); let mut lang="eng".to_string(); let mut name=String::new(); let mut default=false; let mut forced=false;
                children(&b,te.data,te.end,|x|match x.id {
                    0xd7=>n=uint(&b,x),0x83=>typ=uint(&b,x),0x86=>codec=text(&b,x),0x22b59c|0x22b59d=>lang=text(&b,x),0x536e=>name=text(&b,x),0x88=>default=uint(&b,x)!=0,0x55aa=>forced=uint(&b,x)!=0,_=>{}
                });
                let sub=if codec.starts_with("S_TEXT/") {Some("text")} else if codec=="S_HDMV/PGS" {Some("pgs")} else {None};
                tracks.push(json!({"num":n,"type":if typ==1{"video"}else if typ==2{"audio"}else if typ==17{"sub"}else{"other"},"codec":codec,"lang":lang,"name":name,"isDefault":default,"forced":forced,"sub":sub}));
            });
        } else if top.id==0x1549a966 {
            children(&b,top.data,top.end,|x|if x.id==0x2ad7b1{scale=uint(&b,x)});
        } else if top.id==CUES {
            cues=top.data.saturating_sub(top.hdr);
        } else if top.id==0x114d9b74 { // SeekHead
            children(&b,top.data,top.end,|seek|{
                if seek.id!=0x4dbb{return;}
                let mut target=0u64; let mut offset=0u64;
                children(&b,seek.data,seek.end,|x|{
                    if x.id==0x53ab {
                        let bytes=&b[x.data as usize..x.end as usize];
                        for v in bytes {target=(target<<8)|(*v as u64);}
                    } else if x.id==0x53ac {offset=uint(&b,x);}
                });
                if target==CUES && offset>0 {cues=segment_start.saturating_add(offset);}
            });
        }
    });

    // Some muxers omit SeekHead. In that case inspect a bounded tail window
    // where the Cues element is normally stored; never read the whole movie.
    if cues==0 && st.size>1024*1024 {
        let tail_len=st.size.min(64*1024*1024);
        let tail_start=st.size-tail_len;
        let tail=read_at(be,p,tail_start,tail_len)?;
        let mut at=0usize;
        while at+8<tail.len() {
            if let Some(h)=head(&tail,at) {
                if h.id==CUES {cues=tail_start+at as u64;break;}
                if h.end==u64::MAX || h.end as usize<=at || h.end as usize>tail.len(){at+=1;} else {at=h.end as usize;}
            } else {at+=1;}
        }
    }
    if tracks.is_empty(){return Err(err("EINVAL","No Matroska tracks found"));}
    Ok((cues,segment_start,scale,tracks))
}
fn cue_list(be:&Arc<dyn Backend>,p:&str,pos:u64,segment_start:u64,track:u64)->R<Vec<(u64,u64,u64)>>{
    if pos==0{return Err(err("ENOINDEX","This file has no subtitle index"));}
    let b=read_at(be,p,pos,64*1024*1024)?;
    let h=head(&b,0).ok_or_else(||err("EINVAL","Invalid Matroska cue index"))?;
    if h.id!=CUES{return Err(err("EINVAL","Invalid Matroska cue index"));}
    let mut out=Vec::new();
    children(&b,h.data,h.end,|cp|{
        if cp.id!=0xbb{return;}
        let mut time=0u64; let mut positions=Vec::new();
        children(&b,cp.data,cp.end,|x|{
            if x.id==0xb3 {time=uint(&b,x);}
            if x.id==0xb7 {
                let mut tr=0;let mut cl=0;let mut rel=0;
                children(&b,x.data,x.end,|y|match y.id{0xf7=>tr=uint(&b,y),0xf1=>cl=uint(&b,y),0xf0=>rel=uint(&b,y),_=>{}});
                positions.push((tr,segment_start.saturating_add(cl),rel));
            }
        });
        for (tr,cl,rel) in positions {if tr==track{out.push((time,cl,rel));}}
    });
    if out.is_empty(){return Err(err("ENOINDEX","No indexed subtitle blocks found for this track"));}
    Ok(out)
}
#[derive(Clone)]
struct SubtitleBlock { raw:String, rel_ms:i64, duration_ms:Option<i64> }

fn parse_block_payload(b:&[u8], h:H, track:u64, duration:Option<u64>)->Option<SubtitleBlock>{
    let d=h.data as usize;
    let (tn,tl)=vint(b,d,false)?;
    if tn!=track || d+tl+3>h.end as usize{return None;}
    let tc=i16::from_be_bytes([b[d+tl],b[d+tl+1]]) as i64;
    let flags=b[d+tl+2];
    // Laced subtitle text blocks are not valid for the formats handled here.
    if flags&6!=0{return None;}
    let raw=String::from_utf8_lossy(&b[d+tl+3..h.end as usize]).to_string();
    Some(SubtitleBlock{raw,rel_ms:tc,duration_ms:duration.map(|v|v as i64)})
}
fn blocks_in_cluster(b:&[u8], track:u64)->Vec<SubtitleBlock>{
    let mut out=Vec::new();
    let ch=match head(b,0){Some(h) if h.id==CLUSTER=>h,_=>return out};
    let mut cluster_ts=0u64;
    let mut elems=Vec::new();
    children(b,ch.data,ch.end,|x|{
        if x.id==0xe7{cluster_ts=uint(b,x);}
        else if x.id==0xa3 {if let Some(block)=parse_block_payload(b,x,track,None){elems.push(block);}}
        else if x.id==0xa0 {
            let mut block=None;let mut duration=None;
            children(b,x.data,x.end,|y|{
                if y.id==0xa1{block=Some(y);}
                else if y.id==0x9b{duration=Some(uint(b,y));}
            });
            if let Some(h)=block{if let Some(block)=parse_block_payload(b,h,track,duration){elems.push(block);}}
        }
    });
    // Caller will add the Cluster timestamp and convert using the track time scale.
    for block in elems {
        out.push(SubtitleBlock{raw:block.raw,rel_ms:cluster_ts as i64 + block.rel_ms,duration_ms:block.duration_ms});
    }
    out
}
fn block_at(be:&Arc<dyn Backend>,p:&str,cluster:u64,_rel:u64,track:u64,scale:f64)->R<Vec<SubtitleBlock>>{
    // Read and parse all blocks in the indexed Cluster, not merely one cue block.
    // Some files index clusters containing many subtitle events.
    let b=read_at(be,p,cluster,16*1024*1024)?;
    let mut blocks=blocks_in_cluster(&b,track);
    // Convert EBML ticks to milliseconds; rel_ms currently stores ticks.
    for block in blocks.iter_mut(){
        block.rel_ms=(block.rel_ms as f64*scale/1000.0) as i64;
        if let Some(d)=block.duration_ms {block.duration_ms=Some((d as f64*scale/1000.0) as i64);}
    }
    Ok(blocks)
}
pub fn tracks(be:&Arc<dyn Backend>,p:&str)->R<Value>{
    let (_,_,_,t)=info(be,p)?; Ok(json!({"tracks":t}))
}
pub fn subs(be:&Arc<dyn Backend>,p:&str,track:u64,from:f64)->R<Vec<u8>>{
    let (cues,segment_start,scale,tracks)=info(be,p)?;
    let tr=tracks.iter().find(|x|x["num"].as_u64()==Some(track)).ok_or_else(||err("ENOENT","No such subtitle track"))?;
    let codec=tr["codec"].as_str().unwrap_or("");
    if !codec.starts_with("S_TEXT/"){return Err(err("EINVAL",format!("Unsupported subtitle format {}",codec)));}
    let list=cue_list(be,p,cues,segment_start,track)?;
    let mut out=String::new(); let factor=scale as f64/1_000_000.0;
    for (time,cluster,rel) in list {
        let cl=read_at(be,p,cluster,128)?;
        let ch=head(&cl,0).ok_or_else(||err("EINVAL","Invalid cluster"))?;
        let mut ts=0u64;
        children(&cl,ch.data,ch.end,|x|if x.id==0xe7{ts=uint(&cl,x)});
        let raw=block_at(be,p,cluster,rel,track,factor)?;
        if let Some(v)=raw {
            let mut txt=v["raw"].as_str().unwrap_or("").to_string();
            if codec.contains("ASS")||codec.contains("SSA"){
                let parts:Vec<&str>=txt.splitn(9,',').collect(); if parts.len()==9{txt=parts[8].to_string();}
                txt=txt.replace("\\N","\n").replace("\\n","\n").replace("\\h"," ").replace('{',"").replace('}',"");
            }
            let txt=txt.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;");
            if txt.trim().is_empty(){continue;}
            let start=time as f64*factor;
            if start+from < 0.0 {continue;}
            let end=start+4.0;
            out.push_str(&format!("{{\"s\":{},\"e\":{},\"text\":{}}}\n",(start*1000.0) as i64,(end*1000.0) as i64,json!(txt)));
        }
    }
    out.push_str("{\"done\":true}\n");
    Ok(out.into_bytes())
}
