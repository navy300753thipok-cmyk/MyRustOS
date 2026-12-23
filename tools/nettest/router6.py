# a pretend IPv6-only network: python router6.py LISTEN_PORT QEMU_PORT
import socket,sys,struct,random,hashlib,time
s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); s.bind(('127.0.0.1',int(sys.argv[1]))); to=('127.0.0.1',int(sys.argv[2]))
s.setsockopt(socket.SOL_SOCKET,socket.SO_RCVBUF,1<<22)
ip=lambda t:socket.inet_pton(socket.AF_INET6,t); show=lambda b:socket.inet_ntop(socket.AF_INET6,b)
MAC=bytes.fromhex('020000000001'); R=ip('fe80::1'); WEB=ip('2001:db8:9::80'); DEAD=ip('2001:db8:9::dead'); P=ip('2001:db8:1::')[:8]
def csum(b):
    if len(b)&1:b+=b'\0'
    t=sum(struct.unpack('>%dH'%(len(b)//2),b))
    while t>>16:t=(t&0xffff)+(t>>16)
    return ~t&0xffff
def send(dmac,src,dst,proto,body,at,hops=255,bad=False):
    body=bytearray(body); body[at:at+2]=b'\0\0'
    c=csum(src+dst+struct.pack('>II',len(body),proto)+bytes(body)); body[at:at+2]=struct.pack('>H',c^(1 if bad else 0))
    s.sendto(dmac+MAC+b'\x86\xdd'+struct.pack('>IHBB',6<<28,len(body),proto,hops)+src+dst+bytes(body),to)
def ra(dmac=b'\x33\x33\0\0\0\x01',dst=ip('ff02::1'),hops=255,prefix=P,life=1800):
    m=struct.pack('>BBHBBHII',134,0,0,64,0,life,0,0)+b'\x01\x01'+MAC+struct.pack('>BBBBIII',3,4,64,0xc0,86400,14400,0)+prefix+bytes(8)+struct.pack('>BBHI',25,3,0,1800)+R
    send(dmac,R,dst,58,m,2,hops)
conflicts=1; conns={}; log=lambda *a:print(*a,flush=True); known={}; random.seed(5); syns=0
def fuzz(mac,victim):
    for i in range(3000):
        kind=random.choice([1,2,3,4,128,129,133,134,135,136,137,0])
        n=random.randrange(4,200); m=bytearray(random.randbytes(n)); m[0]=kind
        if kind in(134,) and n>24: m[16]=random.choice([1,3,5,25]); m[17]=random.choice([0,1,3,4,30])
        if kind==134 and n>12: m[6:8]=b'\0\0' # not a new way out
        send(mac,random.choice([R,WEB,random.randbytes(16),bytes(16)]),random.choice([victim,ip('ff02::1')]),58,m,2,random.choice([255,64]))
        if i%4==0:
            p=random.randbytes(random.randrange(0,90)); s.sendto(mac+MAC+b'\x86\xdd'+p,to)
            s.sendto(mac+MAC+b'\x86\xdd'+b'\x60\0\0\0'+struct.pack('>HBB',random.randrange(0,80),random.choice([0,43,60,44,6,17,58]),64)+WEB+victim+random.randbytes(random.randrange(0,80)),to)
        if i%50==0: time.sleep(.01)
    ra(hops=64,prefix=ip('2001:db8:bad::')[:8]) # from outside: must be ignored
    log('fuzz done')
while True:
    f=s.recv(4000)
    if f[12:14]!=b'\x86\xdd': continue
    mac=f[6:12]; p=f[14:]; n,proto,hops=struct.unpack('>HBB',p[4:8]); src,dst=p[8:24],p[24:40]; b=p[40:40+n]
    if csum(src+dst+struct.pack('>II',n,proto)+b)!=0: log('BAD CHECKSUM',proto); continue
    if proto==58:
        if b[0]==133: log('RS from',show(src)); ra()
        elif b[0]==135:
            t=b[8:24]
            if src==bytes(16):
                log('DAD',show(t))
                if t[:8]==P and conflicts: conflicts-=1; log('  conflict!'); send(b'\x33\x33\0\0\0\x01',t,ip('ff02::1'),58,struct.pack('>BBHI',136,0,0,0x20000000)+t+b'\x02\x01'+MAC,2)
            elif t in(R,): send(mac,t,src,58,struct.pack('>BBHI',136,0,0,0x60000000)+t+b'\x02\x01'+MAC,2)
            else: log('asked for',show(t))
        elif b[0]==128: send(mac,dst,src,58,b'\x81\0\0\0'+b[4:],2,64)
    elif proto==17 and b[2:4]==b'\0\x35':
        q=b[8:]; i=12; name=[]
        while q[i]: name.append(q[i+1:i+1+q[i]].decode()); i+=1+q[i]
        kind=q[i+2]; name='.'.join(name); a=[]
        if kind==28: a={'six.test':[WEB],'half.test':[DEAD,WEB],'none.test':[]}.get(name,[])
        log('DNS',name,kind,len(a)); r=q[:2]+b'\x81\x80\0\x01'+struct.pack('>HHH',len(a),0,0)+q[12:i+5]+b''.join(b'\xc0\x0c\0\x1c\0\x01\0\0\0\x3c\0\x10'+x for x in a)
        send(mac,dst,src,17,b[2:4]+b[:2]+struct.pack('>HH',8+len(r),0)+r,6,64)
    elif proto==6:
        if dst!=WEB: log('SYN to',show(dst)); continue
        if len(p)>1280:
            log('too big',len(p)) if not known.get('big') else 0; known['big']=1
            send(mac,R,src,58,struct.pack('>BBHI',2,0,0,1280)+p[:1200],2,64); continue
        sp,dp,seq,ack=struct.unpack('>HHII',b[:12]); fl=b[13]; d=b[(b[12]>>4)*4:]; k=(src,sp)
        def out(fl,sq,ak,data=b'',opt=b''): send(mac,WEB,src,6,struct.pack('>HHIIBBHHH',dp,sp,sq&0xffffffff,ak&0xffffffff,(20+len(opt))//4<<4,fl,60000,0,0)+opt+data,16,64)
        if fl&2: log('SYN options',b[20:24].hex(),'from',show(src)); conns[k]=[1001,seq+1,b'']; out(18,1000,seq+1,opt=b'\x02\x04\x05\xa0'); continue
        c=conns.get(k)
        if not c or fl&4: continue
        if d and seq==c[1]: c[1]+=len(d); c[2]+=d
        if d: out(16,c[0],c[1])
        if b'\r\n\r\n' in c[2]:
            h,_,body=c[2].partition(b'\r\n\r\n'); want=0
            for l in h.lower().split(b'\r\n'):
                if l.startswith(b'content-length:'): want=int(l[15:])
                if l.startswith(b'expect') and not body and len(c)<4: c.append(1); m=b'HTTP/1.1 100 Continue\r\n\r\n'; out(24,c[0],c[1],m); c[0]+=len(m)
            if len(body)>=want:
                t=(h.split(b' ')[0]+b' %d bytes md5 '%len(body)+hashlib.md5(body).hexdigest().encode()+b'\n'); m=b'HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n'%len(t)+t
                out(25,c[0],c[1],m); log('served',t); c[2]=b''
                if want and 'f' not in known: known['f']=1; fuzz(mac,src)
        if fl&1: out(16,c[0]+1,c[1]+1)
