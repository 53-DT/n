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
fn read_at(be:&Arc<dyn Backend>,p:&str,file_size:u64,pos:u64,len:u64)->R<Vec<u8>>{
    if pos>=file_size { return Ok(Vec::new()); }
    let actual=len.min(file_size-pos);
    if actual==0 { return Ok(Vec::new()); }
    let mut r=be.read(p,pos,Some(pos.saturating_add(actual).saturating_sub(1)))?;
    let mut v=Vec::with_capacity(actual.min(1024*1024) as usize);
    r.read_to_end(&mut v).map_err(|e|err("EIO",e.to_string()))?;
    Ok(v)
}
fn info(be:&Arc<dyn Backend>,p:&str)->R<(u64,u64,u64,Vec<Value>)>{
    let st=be.stat(p)?;
    if st.is_directory{return Err(err("EINVAL","Is a folder"));}
    let b=read_at(be,p,st.size,0,st.size.min(1024*1024))?;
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
        let tail=read_at(be,p,st.size,tail_start,tail_len)?;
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
#[derive(Clone, Copy)]
struct Cue { time:u64, cluster:u64, rel:u64, duration:Option<u64> }

fn cue_list(be:&Arc<dyn Backend>,p:&str,pos:u64,segment_start:u64,track:u64)->R<Vec<Cue>>{
    if pos==0{return Err(err("ENOINDEX","This file has no subtitle index"));}
    let file_size=be.stat(p)?.size;
    let b=read_at(be,p,file_size,pos,64*1024*1024)?;
    let h=head(&b,0).ok_or_else(||err("EINVAL","Invalid Matroska cue index"))?;
    if h.id!=CUES{return Err(err("EINVAL","Invalid Matroska cue index"));}
    let mut out=Vec::new();
    children(&b,h.data,h.end,|cp|{
        if cp.id!=0xbb{return;}
        let mut time=0u64;
        let mut positions=Vec::new();
        children(&b,cp.data,cp.end,|x|{
            if x.id==0xb3 {time=uint(&b,x);}
            if x.id==0xb7 {
                let mut tr=0u64;let mut cl=0u64;let mut rel=None;let mut dur=None;
                children(&b,x.data,x.end,|y|match y.id{
                    0xf7=>tr=uint(&b,y),0xf1=>cl=uint(&b,y),0xf0=>rel=Some(uint(&b,y)),0xb2=>dur=Some(uint(&b,y)),_=>{}
                });
                positions.push((tr,cl,rel,dur));
            }
        });
        for (tr,cl,rel,dur) in positions {
            if tr==track {
                if let Some(relative)=rel {
                    out.push(Cue{time,cluster:segment_start.saturating_add(cl),rel:relative,duration:dur});
                }
            }
        }
    });
    if out.is_empty(){return Err(err("ENOINDEX","No indexed subtitle blocks found for this track"));}
    out.sort_by_key(|c|c.time);
    Ok(out)
}

#[derive(Clone)]
struct SubtitleBlock { raw:String, start_ms:i64, duration_ms:Option<i64> }

fn parse_block_payload(b:&[u8], h:H, track:u64, duration:Option<u64>)->Option<SubtitleBlock>{
    let d=h.data as usize;
    let (tn,tl)=vint(b,d,false)?;
    if tn!=track || d+tl+3>h.end as usize{return None;}
    let tc=i16::from_be_bytes([b[d+tl],b[d+tl+1]]) as i64;
    let flags=b[d+tl+2];
    if flags&6!=0{return None;} // subtitle lacing is not supported
    let raw=String::from_utf8_lossy(&b[d+tl+3..h.end as usize]).to_string();
    Some(SubtitleBlock{raw,start_ms:tc,duration_ms:duration.map(|v|v as i64)})
}

// Mirror the original app's indexed extraction: CueRelativePosition points
// directly to the indexed Block/SimpleBlock within Cluster data.
fn block_at(be:&Arc<dyn Backend>,p:&str,cue:Cue,track:u64,scale:f64)->R<Option<SubtitleBlock>>{
    let file_size=be.stat(p)?.size;
    let cluster_header=read_at(be,p,file_size,cue.cluster,64*1024)?;
    let ch=head(&cluster_header,0).ok_or_else(||err("EINVAL","Invalid Matroska Cluster"))?;
    if ch.id!=CLUSTER{return Err(err("EINVAL","Cue does not point to a Cluster"));}
    let mut cluster_ts=None;
    children(&cluster_header,ch.data,ch.end,|x|if x.id==0xe7{cluster_ts=Some(uint(&cluster_header,x));});
    let block_pos=ch.data.saturating_add(cue.rel);
    let block_data=read_at(be,p,file_size,block_pos,1024*1024)?;
    let bh=head(&block_data,0).ok_or_else(||err("EINVAL","Invalid indexed subtitle block"))?;
    let mut parsed=None;
    let mut duration=cue.duration;
    if bh.id==0xa3 {
        parsed=parse_block_payload(&block_data,bh,track,None);
    } else if bh.id==0xa0 {
        children(&block_data,bh.data,bh.end,|x|{
            if x.id==0xa1 {parsed=parse_block_payload(&block_data,x,track,duration);}
            else if x.id==0x9b {duration=Some(uint(&block_data,x));}
        });
        if let Some(ref mut block)=parsed {block.duration_ms=duration.map(|d|d as i64);}
    }
    let mut block=match parsed {Some(x)=>x,None=>return Ok(None)};
    let k=scale/1_000_000.0;
    let ticks=cluster_ts.map(|ts|ts as i64 + block.start_ms).unwrap_or(cue.time as i64);
    block.start_ms=(ticks as f64*k) as i64;
    if let Some(d)=duration {block.duration_ms=Some((d as f64*k) as i64);}
    Ok(Some(block))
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
    let mut out=String::new();
    // Like the original app, prioritize cues at/after the playback position,
    // then walk backwards through earlier cues for currently-active subtitles.
    let threshold=(((from.max(0.0)-10.0).max(0.0)*1000.0)/(scale as f64/1_000_000.0)) as u64;
    let mut ordered:Vec<Cue>=list.iter().filter(|c|c.time>=threshold).cloned().collect();
    let mut earlier:Vec<Cue>=list.iter().filter(|c|c.time<threshold).cloned().collect();
    earlier.reverse(); ordered.extend(earlier);
    let mut bad_cues=0usize;
    for cue in ordered {
        // A Matroska Cues index can contain stale or malformed positions.
        // The reference implementation isolates each indexed read: one bad
        // Cue must not abort the entire subtitle stream.
        let block=match block_at(be,p,cue,track,scale as f64) {
            Ok(Some(b))=>b,
            Ok(None)=>continue,
            Err(_)=>{bad_cues+=1;continue;}
        };
        let start_ms=block.start_ms;
        if start_ms as f64/1000.0 < from-10.0 {continue;}
        let mut txt=block.raw;
        if codec.contains("ASS")||codec.contains("SSA"){
            let parts:Vec<&str>=txt.splitn(9,',').collect();
            if parts.len()==9{txt=parts[8].to_string();}
            txt=txt.replace("\\N","\n").replace("\\n","\n").replace("\\h"," ").replace('{',"").replace('}',"");
        }
        txt=txt.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;");
        if txt.trim().is_empty(){continue;}
        let end_ms=start_ms+block.duration_ms.unwrap_or(4000).max(1);
        out.push_str(&format!("{{\"s\":{},\"e\":{},\"text\":{}}}\n",start_ms,end_ms,json!(txt)));
    }
    out.push_str("{\"done\":true}\n");
    Ok(out.into_bytes())
}
