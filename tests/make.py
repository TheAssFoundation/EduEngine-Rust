import random,sys
rng=random.Random(int(sys.argv[2])); out=open(sys.argv[1],'w'); n=0; want=int(sys.argv[3])
while n<want:
    m=rng.choice([1,2,7,16,64,100,1000,4096,65536,1<<30]); lines=[]
    if rng.random()<.5:
        lines.append(f'V {m}'); top=max(1,m//rng.choice([1,2,4,16,64])); same=rng.random()<.3; grow=rng.uniform(.3,.8)
        for _ in range(rng.randint(5,400)):
            if rng.random()<grow: lines.append(f'A {top if same else rng.randint(1,top) if rng.random()<.97 else m+rng.randint(0,3)}')
            else: lines.append(f'F {rng.randrange(1<<20)}')
    else:
        lines.append(f'R {m}'); top=max(1,m//rng.choice([1,2,3,5,16])); d=c=0; dd=cc=0
        for _ in range(rng.randint(5,400)):
            x=rng.random()
            if x<.6: lines.append(f'S {rng.randint(0,top) if rng.random()<.97 else m+rng.randint(0,3)}')
            elif x<.8: d+=rng.randint(0,2); c+=rng.randint(0,2); lines.append(f'E {d} {c}')
            else: dd=min(d,dd+rng.randint(0,3)); cc=min(c,cc+rng.randint(0,3)); lines.append(f'C {dd} {cc}')
    out.write('\n'.join(lines)+'\n'); n+=len(lines)
