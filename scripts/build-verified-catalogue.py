"""Reproduce the verified batch from a local shaders.rpf archive."""
import argparse
import csv
import mmap
import struct
import sys
import zlib
from collections import Counter, defaultdict
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("archive", type=Path, help="local shaders.rpf")
parser.add_argument("output", type=Path, help="new directory for cache/pipelines and catalogue.csv")
parser.add_argument("--tools", required=True, type=Path, help="directory containing the six shader helper modules")
args = parser.parse_args()
if args.output.exists():
    parser.error("output directory already exists")
if not args.archive.is_file():
    parser.error("archive must be an existing file")

from blake3 import blake3
sys.path.insert(0, str(args.tools.resolve()))
import shader_library as L, shader_carve as C

U=lambda d,i:struct.unpack_from('<I',d,i)[0]
skip={8893,10539,10540,10543,12510}
candidates=defaultdict(set)
containers={}
def index(data,stage=None,key=None):
 parts=C.parts(data)
 sn={'vs':0,'ps':1,'ms':7}.get(C.shader_model(data,parts)[0])
 if sn is None:return
 assert stage is None or stage==sn
 if 'HASH' not in parts:return
 off,n=parts['HASH'];assert n>=20
 hc=blake3(data).digest();assert key is None or hc==key
 candidates[sn,data[off+4:off+20]].add(hc)
 containers[hc]=(sn,data)
with args.archive.open('rb') as f,mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ) as ar:
 b=bytearray();pos=0x10579000
 while True:
  match = L.ZHDR.search(ar, pos)
  if match is None:
   parser.error("could not locate the verified archive's shader library")
  s=match.start();raw=ar[s:s+131072];dec=zlib.decompressobj();b.extend(dec.decompress(raw));assert dec.eof;pos=s+len(raw)-len(dec.unused_data);h=L.header(b);l=L.layout(h)
  if len(b)>=l['code']:break
 blobs=L.table(b,l['blob_table'],h['blobs'])
 pos=0
 while (mt:=C.ENTRY.search(ar,pos,0x10579000)) is not None:
  pos=mt.end(1)+1;cs=int.from_bytes(mt[3],'little');sz=int.from_bytes(mt[5],'little')
  if not(16<cs<64<<20 and 32<sz<256<<20):continue
  start=mt.end();dec=zlib.decompressobj(-15)
  try:data=dec.decompress(ar[start:start+cs],sz+1)
  except zlib.error:continue
  if dec.eof and len(data)==sz and data.startswith(b'DXBC'):
   pos=start+cs;index(data)
def blob(i):
 off,n=blobs[i];return b[l['blob_data']+off:l['blob_data']+off+n]
def recipe(j):
 r=b[128+j*112:128+(j+1)*112]
 a,m=map(blob,struct.unpack_from('<II',r,8))
 cfg=U(a,4);primary,secondary=struct.unpack_from('<HH',a,40)
 assert cfg in (4,6) and primary=={4:0x11c,6:0x170}[cfg] and primary+secondary+28==len(a) and U(a,8)==0x100060 and U(m,4)==0x1000
 if m[0x27:0x2d]!=bytes([0,1,0,0,0,0]):return 'metadata'
 ctx=0x58+0x54*(cfg==6);cw=lambda n:U(a,ctx+n);ff=lambda n:struct.unpack_from('<f',a,ctx+n)[0]
 rt=m[0x25]&15;top=m[0x26]&63
 assert U(m,0x18)==0 and rt<=8 and top in (2,3,19) and (cfg!=6 or top==3) and U(m,0x3c)==12 and not any(m[0x40:0x4c])
 stages=[]
 for k in range(7):
  pi,bi=struct.unpack_from('<II',r,56+8*k)
  if pi==L.NONE:continue
  stage={0:1,1:0,2:7}.get(k,9)
  dg=bytes(L.stage_digest(blob(bi)) or b'') if bi!=L.NONE else b''
  hits=candidates[stage,dg]
  if len(hits)!=1:return 'shader'
  stages.append((stage,next(iter(hits))))
 stages.sort(key=lambda entry:entry[0]==1)
 hdr=bytes([len(stages)])+b''.join(bytes([stage])+hc for stage,hc in stages)+b'\x01'
 rz,dz,sw=cw(0x48),cw(0x60),cw(0x64)
 assert (rz&3)<3 and cw(0x4c)==8 and ff(0x5c)==int(ff(0x5c)) and cw(0x68)==cw(0x6c) and cw(0x70)==0
 N=[0,m[0x2c]&1]
 op={0:1,1:2,4:3,2:4,3:5}
 for i in range(8):
  w=cw(0x78+i*4);assert w>>31==1
  en=(w>>30)&1
  vals=[(w&31)+1,((w>>8)&31)+1,op[(w>>5)&7],((w>>16)&31)+1,((w>>24)&31)+1,op[(w>>21)&7]] if en else [2,1,1,2,1,1]
  N += [en,0,*vals,m[0x2d+i],(cw(0x74)>>(4*i))&15]
 N += [U(m,0x1c),((rz>>8)&7)+1,[1,2,3][rz&3],int(not(rz&4)),int(ff(0x5c))&0xffffffff,int(not(cw(0x44)&(1<<26))),0,0,0,0]
 N += [dz>>1&1,dz>>2&1,(dz>>4&7)+1,dz&1,a[ctx+0x69],a[ctx+0x6a]]
 stb=(0,1,3,5,6,7,8,9,2,4,10,11,12,13,14,15)
 for shifts,comp in [((0,8,4),8),((12,20,16),20)]:
  vs=[stb.index(sw>>k&15)+1 for k in shifts];assert max(vs)<=8;N.extend(vs);N.append((dz>>comp&7)+1)
 pc=lambda v:{118:45,119:46,120:47}.get(v,v)
 target=lambda v:{86:28,115:28,67:10}.get(v,pc(v))
 N += [m[0x27]&3,top,rt,*map(target,m[16:24]),pc(m[0x24]),1,0]
 vals=struct.pack('<BIf120I',dz>>3&1,cw(0x54),ff(0x58)/16,*N)
 pos=0x50;n=U(m,0x4c);vals+=bytes([n])
 for i in range(n):
  ln=U(m,pos);pos+=4;nm=m[pos:pos+ln];pos+=ln;assert nm[-1]==0 and 0 not in nm[:-1]
  fields=list(struct.unpack_from('<6I',m,pos));pos+=24;fields[1]=pc(fields[1])
  vals+=bytes([ln-1])+bytes(nm[:-1])+struct.pack('<6I',*fields)
 assert not any(m[pos:])
 return hdr+vals,stages
scratch=args.output.resolve()
out=scratch/'cache/pipelines'
entries=[];needed=set();excluded=Counter()
for j in range(h['graphics']):
 result=recipe(j)
 if j in skip:
  continue
 if isinstance(result,str):
  excluded[result]+=1;continue
 payload,stages=result
 entries.append((j,struct.unpack_from('<Q',b,128+112*j)[0],blake3(payload).digest()[:16]+payload))
 needed.update(hc for _,hc in stages)
if len(entries) != 23957 or excluded != {"shader": 1488, "metadata": 21} or len(needed) != 14927:
 parser.error(f"archive does not match the verified batch: {len(entries)} recipes, {len(needed)} shaders, excluded {dict(excluded)}")
out.mkdir(parents=True)
with (out/'known-shaders.bin').open('xb') as f:
 for hc in sorted(needed):
  sn,data=containers[hc];f.write(bytes([sn])+hc+struct.pack('<I',len(data))+data)
with (out/'known-pipelines.bin').open('xb') as f,(scratch/'catalogue.csv').open('x',newline='') as mp:
 wr=csv.writer(mp);wr.writerow(['scratch_index','catalogue_record','catalogue_hash'])
 for i,(j,ident,entry) in enumerate(entries):
  f.write(struct.pack('<I',len(entry))+entry);wr.writerow([i,j,f'{ident:016x}'])
print(len(entries),'records;',len(needed),'shaders; excluded:',excluded,flush=True)
