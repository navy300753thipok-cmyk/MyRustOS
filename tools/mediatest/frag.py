"""plain mp4 -> fragmented, one track per file (what sites hand to MediaSource): frag.py IN OUT-video OUT-audio"""
import struct,sys
d=open(sys.argv[1],'rb').read()
def boxes(b,at=0,end=None):
    end=len(b) if end is None else end
    while at+8<=end:
        n,t=struct.unpack('>I4s',b[at:at+8]); h=8
        if n==1: n=struct.unpack('>Q',b[at+8:at+16])[0]; h=16
        if n==0: n=end-at
        yield t,b[at+h:at+n]; at+=n
def find(b,*p):
    for x in p: b=next(c for t,c in boxes(b) if t==x)
    return b
box=lambda t,*c:struct.pack('>I4s',8+sum(map(len,c)),t)+b''.join(c)
u=lambda *v:struct.pack('>%dI'%len(v),*v)
moov=find(d,b'moov')
for trak in (c for t,c in boxes(moov) if t==b'trak'):
    kind=find(trak,b'mdia',b'hdlr')[8:12]; stbl=find(trak,b'mdia',b'minf',b'stbl'); mdhd=find(trak,b'mdia',b'mdhd'); scale=struct.unpack('>I',mdhd[20:24] if mdhd[0] else mdhd[12:16])[0]
    I=lambda b,i:struct.unpack('>I',b[i:i+4])[0]
    sz=find(stbl,b'stsz'); n=I(sz,8); size=[I(sz,4) or I(sz,12+4*i) for i in range(n)]
    co=find(stbl,b'stco'); ch=[I(co,8+4*i) for i in range(I(co,4))]; sc=find(stbl,b'stsc'); runs=[(I(sc,8+12*i),I(sc,12+12*i)) for i in range(I(sc,4))]
    off=[];k=0
    for c,a in enumerate(ch):
        per=[p for f,p in runs if f<=c+1][-1]
        for _ in range(per):
            if k<n: off.append(a); a+=size[k]; k+=1
    ts=find(stbl,b'stts'); dur=[]
    for i in range(I(ts,4)): dur+=[I(ts,12+8*i)]*I(ts,8+8*i)
    ct=[0]*n
    try:
        c=find(stbl,b'ctts'); ct=[]
        for i in range(I(c,4)): ct+=[I(c,12+8*i)]*I(c,8+8*i)
    except StopIteration: pass
    keys=set(range(n))
    try: s=find(stbl,b'stss'); keys={I(s,8+4*i)-1 for i in range(I(s,4))}
    except StopIteration: pass
    e=u(0,0); empty=box(b'stbl',box(b'stsd',find(stbl,b'stsd')),box(b'stts',e),box(b'stsc',e),box(b'stsz',u(0,0,0)),box(b'stco',e))
    minf=b''.join(box(t,c) for t,c in boxes(find(trak,b'mdia',b'minf')) if t!=b'stbl')+empty
    mdia=box(b'mdia',box(b'mdhd',mdhd),box(b'hdlr',find(trak,b'mdia',b'hdlr')),box(b'minf',minf))
    tk=find(trak,b'tkhd'); tid=I(tk,12)
    out=box(b'ftyp',b'iso5\0\0\0\0iso5dash')+box(b'moov',box(b'mvhd',u(0,0,0,1000,0)+bytes(80)),box(b'trak',box(b'tkhd',tk),mdia),box(b'mvex',box(b'trex',u(0,tid,1,0,0,0))))
    i=0;t=0;seq=1
    while i<n:
        j=i+1;t2=t+dur[i]
        while j<n and not (kind==b'vide' and j in keys) and (t2-t)<scale*2: t2+=dur[j]; j+=1
        body=b''.join(d[off[x]:off[x]+size[x]] for x in range(i,j))
        def moof(o): return box(b'moof',box(b'mfhd',u(0,seq)),box(b'traf',box(b'tfhd',u(0x20000,tid)),box(b'tfdt',struct.pack('>IQ',0x1000000,t)),box(b'trun',u(0xf01,j-i,o),b''.join(u(dur[x],size[x],0x2000000 if x in keys else 0x1010000,ct[x]) for x in range(i,j)))))
        out+=moof(len(moof(0))+8)+box(b'mdat',body); i=j;t=t2;seq+=1
    open(sys.argv[2 if kind==b'vide' else 3],'wb').write(out); print(kind,n,seq-1,'fragments',len(out))
