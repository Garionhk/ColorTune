import sys,os,io,glob,itertools
import numpy as np
from PIL import Image,ImageDraw,ImageCms,ImageOps
import pillow_heif; pillow_heif.register_heif_opener()
from scipy.ndimage import map_coordinates,gaussian_filter1d
S=os.path.dirname(os.path.abspath(__file__)); REF=sys.argv[1]
srgb=ImageCms.createProfile('sRGB')
def load(p,n=640):
    im=ImageOps.exif_transpose(Image.open(p)); icc=im.info.get('icc_profile'); im=im.convert('RGB')
    im.thumbnail((n,n),Image.LANCZOS)
    if icc: im=ImageCms.profileToProfile(im,ImageCms.ImageCmsProfile(io.BytesIO(icc)),srgb)
    return np.asarray(im,np.float64)/255
lin=lambda c:np.where(c<=.04045,c/12.92,((np.maximum(c,0)+.055)/1.055)**2.4)
enc=lambda c:np.where(c<=.0031308,c*12.92,1.055*np.maximum(c,1e-12)**(1/2.4)-.055)
M1=np.array([[.4122214708,.5363325363,.0514459929],[.2119034982,.6806995451,.1073969566],[.0883024619,.2817188376,.6299787005]])
M2=np.array([[.2104542553,.793617785,-.0040720468],[1.9779984951,-2.428592205,.4505937099],[.0259040371,.7827717662,-.808675766]])
I1,I2=np.linalg.inv(M1),np.linalg.inv(M2)
ok=lambda r:np.cbrt(lin(r)@M1.T)@M2.T
iok=lambda o:enc(((o@I2.T)**3)@I1.T)
X=np.array([[.4124564,.3575761,.1804375],[.2126729,.7151522,.072175],[.0193339,.119192,.9503041]]);W=X.sum(1)
def lab(r):
    t=lin(r)@X.T/W; f=np.where(t>.008856,np.cbrt(t),7.787*t+16/116)
    return np.stack([116*f[...,1]-16,500*(f[...,0]-f[...,1]),200*(f[...,1]-f[...,2])],-1)
dE=lambda a,b:np.linalg.norm(lab(np.clip(a,0,1))-lab(np.clip(b,0,1)),axis=-1)  # dE76
def samp(im):
    p=im.reshape(-1,3); k=(p.max(1)<.985)&(p.max(1)>.02); p=p[k] if k.sum()>1000 else p
    return p[np.random.default_rng(0).choice(len(p),min(len(p),40000),False)]
def sq(C,p):
    w,v=np.linalg.eigh(C); return (v*np.maximum(w,1e-9)**p)@v.T
def mk(Cs,Cr):
    a,b=sq(Cs,.5),sq(Cs,-.5); return b@sq(a@Cr@a,.5)@b
def reinhard(s,r):
    s,r=ok(samp(s)),ok(samp(r)); g=r.std(0)/(s.std(0)+1e-6)
    return lambda x:iok((ok(x)-s.mean(0))*g+r.mean(0))
def mkl(s,r):
    s,r=samp(s),samp(r); T=mk(np.cov(s.T),np.cov(r.T))
    return lambda x:(x-s.mean(0))@T+r.mean(0)
def guarded(s,r):
    s,r=ok(samp(s)),ok(samp(r)); q=np.linspace(0,1,256)
    # tone: blended CDF match, slope limited
    a,b=np.quantile(s[:,0],q),np.quantile(r[:,0],q); g=np.linspace(0,1,512)
    c=np.interp(g,a,b); c=.65*c+.35*g; d=np.clip(np.diff(c)*511,.35,2.2)
    c2=np.r_[0,np.cumsum(d)/511]; c2+=np.interp(np.median(s[:,0]),g,c)-np.interp(np.median(s[:,0]),g,c2); c2=gaussian_filter1d(c2,12,mode='nearest')
    c2=np.clip(c2,0,1)
    # chroma: regularised 2x2 MK + tint varying with tone (shadow/mid/high)
    R=np.eye(2)*2e-4; T=mk(np.cov(s[:,1:].T)+R,np.cov(r[:,1:].T)+R); w,v=np.linalg.eigh(T); T=(v*np.clip(w,.4,1.8))@v.T
    K=np.linspace(0,1,9)
    def prof(z):
        o=[]
        for k in K:
            h=np.exp(-.5*((z[:,0]-k)/.12)**2); o.append((h@z[:,1:]+300*z[:,1:].mean(0))/(h.sum()+300))
        return np.array(o)
    ps,pr=prof(s),prof(r)
    def f(x):
        o=ok(x); L=np.interp(o[...,0],g,c2); ms=np.stack([np.interp(o[...,0],K,ps[:,i]) for i in(0,1)],-1); mr=np.stack([np.interp(L,K,pr[:,i]) for i in(0,1)],-1)
        ab=(o[...,1:]-ms)@T+mr; fade=np.clip(np.minimum(L/.12,(1.0-L)/.08),0,1)[...,None]
        return iok(np.concatenate([L[...,None],ab*fade],-1))
    return f
METH=dict(reinhard=reinhard,mkl=mkl,guarded=guarded)
def lut(f,N=33):
    g=np.linspace(0,1,N); G=np.stack(np.meshgrid(g,g,g,indexing='ij'),-1); return np.clip(f(G),0,1)
def app(L,im):
    N=len(L); c=np.moveaxis(im*(N-1),-1,0); return np.stack([map_coordinates(L[...,i],c,order=1,mode='nearest') for i in range(3)],-1)
def swd(a,b):
    a,b=lab(np.clip(samp(a),0,1)),lab(np.clip(samp(b),0,1)); D=np.random.default_rng(1).normal(size=(40,3)); D/=np.linalg.norm(D,axis=1)[:,None]; q=np.linspace(0,1,200)
    return np.mean([np.abs(np.quantile(a@d,q)-np.quantile(b@d,q)).mean() for d in D])
import sklearn.datasets as D0
dd=os.path.join(os.path.dirname(D0.__file__),'images')
T={'china':load(dd+'/china.jpg'),'flower':load(dd+'/flower.jpg'),'sonoma':load('/System/Library/Desktop Pictures/Sonoma.heic'),'horizon':load('/System/Library/Desktop Pictures/.wallpapers/Sonoma Horizon/Sonoma Horizon.heic')}
files=sorted(f for f in os.listdir(REF) if f.endswith('.png'))
idx=[int(i) for i in '0 3 11 14 17 18 21 23 24 31 40'.split()]; idx.remove(31)
R={i:load(os.path.join(REF,files[i])) for i in idx}
print('TEST A: palette distance to reference (sliced Wasserstein, Lab units), LUT error vs direct')
for i in idx:
    row=[]
    for m,F in METH.items():
        v=[];e=[]
        for t in T.values():
            f=F(t,R[i]); L=lut(f); o=app(L,t); v.append(swd(o,R[i])); e.append(dE(o,f(t)).mean())
        row.append(f'{m} {np.mean(v):.1f} (lut {np.mean(e):.2f})')
    print(i,'before %.1f |'%np.mean([swd(t,R[i]) for t in T.values()]),' | '.join(row))
for m in METH:
    c=230;Sx=Image.new('RGB',(c*(len(T)+1),150*len(idx)),'black')
    for y,i in enumerate(idx):
        for x,a in enumerate([R[i]]+[app(lut(METH[m](t,R[i])),t) for t in T.values()]):
            im=Image.fromarray((np.clip(a,0,1)*255).astype('uint8')); im.thumbnail((c-4,146)); Sx.paste(im,(x*c,y*150))
    Sx.save(f'{S}/A_{m}.jpg')
print('TEST B: hidden known grade on photo X -> use as ref -> match photo Y; dE to the true graded Y')
def sCurve(x,k): return x+k*(x*x*(3-2*x)-x)
def look(sh,hi,k,sat):
    def f(x):
        o=ok(x); L=sCurve(o[...,0],k); ab=o[...,1:]*sat+np.array(sh)*(1-L)[...,None]+np.array(hi)*L[...,None]; return np.clip(iok(np.concatenate([L[...,None],ab],-1)),0,1)
    return f
LK={'teal-orange':look((-.05,-.04),(.02,.05),.6,1.1),'warm fade':look((.02,.02),(.01,.05),-.3,.7),'cold low-sat':look((-.01,-.05),(-.02,-.02),.3,.45),'green':look((-.06,.03),(-.04,.03),.4,.9)}
for n,k in LK.items():
    r={m:[] for m in METH}; b=[]; same={m:[] for m in METH}
    for x,y in itertools.permutations(T,2):
        tr=k(T[y]); b.append(dE(T[y],tr).mean())
        for m,F in METH.items(): r[m].append(dE(F(T[y],k(T[x]))(T[y]),tr).mean())
    for y in T:
        h=T[y].shape[1]//2
        for m,F in METH.items(): same[m].append(dE(F(T[y],k(T[y][:,:h]))(T[y]),k(T[y])).mean())
    print(f'{n}: ungraded {np.mean(b):.1f} | different scene:',{m:round(np.mean(v),1) for m,v in r.items()},'| similar scene:',{m:round(np.mean(v),1) for m,v in same.items()})
print('TEST C: skin patches (ColorChecker light/dark) mean dE shift, china target')
sk=np.array([[194,150,130],[115,82,68]])/255
for m,F in METH.items(): print(m,{i:round(dE(F(T['china'],R[i])(sk),sk).mean()) for i in idx})
