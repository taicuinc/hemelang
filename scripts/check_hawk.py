#!/usr/bin/env python3
"""Compare hawk to GNU awk on deterministic programs, stdin, files and reductions."""
import argparse
import os
from pathlib import Path
import random
import shutil
import subprocess
import sys
import tempfile

# Avoid unspecified evaluation order, iteration order, and implementation-specific
# math/PRNG results. gawk runs in its default mode with byte-oriented LC_ALL=C.
SCALARS = [
    r'print 0, 1, 007, .25, 5., 1.20e-5, 1e5, 1E+07',
    r'print 2^3^2,-2^2,(-2)^2, int(-2.5), -7%2, 7%-2, 2^-3',
    r'print 1 || 1/0, 0 && 1/0, (0 ? 1/0 : 7),!0, !""',
    r'a=3;b=a++;c=++a; d=a--;e=--a; print a,b,c,d,e',
    r'a=10;a+=5;a-=4;a*=3;a/=11;a^=3;a%=4;print a',
    r'print (""==0),("0"==0),("01"==1),(x==0),(x==""),(x?"t":"f")',
    r'print "ab" 3+4 "z", 6 7, 1<2?"yes":"no", (1==2?"bad":1?"a":"b")',
    r'print "a\tb\nc\\d\"e", "\101", "\x41", "\r\f\v\b"',
    r'print length(""), length("abc"), index("abc","b"), index("abc",""), index("ab","bc")',
    r'print substr("abcdef",0,3),substr("abcdef",3),substr("abc",8),substr("abcd",2,0)',
    r'print toupper("a z.3-"), tolower("Y*Z"), length("é")',
    r'print sqrt(9),sin(0),cos(0),int(log(exp(1))+0.1),atan2(1,0)',
    r'printf "<%8s> <%*.*s> %c %c %%\n","abc",-7,3,"abcdef",65,"Test"',
    r'printf "%+06d %05i %#o %#X %.3d %u\n", 2, -42, 8, 42, 7, 42',
    r'printf "%12.4g | %.2f | %+06.1f | %.4e | %.3E\n", 12345.6,3.125, 2.25,0.75,75',
    r'print sprintf("%#06x / %.4f / %02d:%02d", 17, 1.25, 7, 9)',
    r'OFMT="%.2f";CONVFMT="%.3f";a=10/3; print a,a "",10.0,1/8',
    r'ORS=":";OFS="|";print 1,2,3;print "end"',
    r'for(i=0;i<10;i++){if(i==1)continue;if(i==7)break;s+=i} print s,i',
    r'i=4;do {if(i==3)continue;print i} while(--i>0); while(i<3){i++}print i',
    r'i=0;for(;;){if(i>4) break; print i++}',
    r'if(1) if(0) print 1; else print 2; if(0) print 3; else if(1) print 4',
    r'a["x"]=3;print ("x" in a),("q" in a),length(a);delete a["x"];print length(a)',
    r'a[1,2]=7; print ((1,2) in a),a[1 SUBSEP 2];delete a[1,2];print length(a)',
    r'a[1]=7;a[4]=8;for(i in a){s+=a[i];delete a[i]}print s,length(a)',
    r'a[1]=1;a[2]=2;delete a;print length(a)',
    r'a[4]=7; print split("a b  c",a),a[2],(4 in a);print split("",a),length(a)',
    r'print split("a::b,:c",a,/[:,]+/),a[1],a[2],a[3]',
    r'print split("a|b||",a,"|"),a[1],a[2],a[3],a[4]',
    r'print split("abc",a,""),a[2]',
    r'print match("abbbba",/a|ab+/),RSTART,RLENGTH;print match("abc",/z/),RSTART,RLENGTH',
    r'x="ababa";print gsub(/a|ab/,"<&>",x),x',
    r'x="abc";print gsub(/x*/,".",x),x',
    r'x="abba";print gsub(/^|$/,"@",x),x',
    r'x="abbba";print sub(/b+/,"\\&",x),x',
    r'x="aab c 03";p="[[:digit:]]{2}";print (x~p),(x!~/[^a-z0-9 ]/)',
    r'x="ab"; print (x~/^ab$/),(x!~/ba/),match(x,/$/),RLENGTH',
    r'print ("z" ~ /[[:upper:]]/),("3" ~ /[^a-z]/),("x" ~ /[xyz]{1,3}/)',
    r'print ENVIRON["HEME_AWK_PROBE"],("HEME_AWK_PROBE" in ENVIRON)',
    r'OFS="|";print NF,RSTART,RLENGTH,NR,FNR,FILENAME,RT,ARGIND,IGNORECASE,($0==0),($1==0)',
    r'$2=x;print ($2==0),($1==0),($3==0),NF;NF=4;print ($4==0), NF',
]
DATA = b"red 2 blue\nblue 3 red\nred   005\tcat\n\nblue -2 expr\nstop 4 end\nlast 0 tail"
RECORDS = [
    r'{print NR,FNR,NF,"<"$0">",$1,$2,$NF}',
    r'{print length,length(),length($0)}',
    r'$1=="red" || $2<0',
    r'/^red/,/^stop/ {print NR, $0}',
    r'NR==2,NR==2 {print "two"} NR==2,/stop/{print NR}',
    r'NR%2&&NF{print NR,$NF} END{print NR,FNR,NF,$0}',
    r'NF{n[$1]++;t[$1]+=$2}END{print n["red"],t["blue"],length(t)}',
    r'BEGIN{OFS=":"} NF{$2+=1;print NF,$0}',
    r'{if(NR==1) next; $4=9;print NF,$0;NF=1;print NF,$0}',
    r'NF{NF+=2;$(NF-1)="more";OFS="|";print $0}',
    r'NF{$0=$1":"$2;print NF,$0,$1}',
    r'NF{print ($2+0),($2==5),($2=="5"),($2?1:0),$2 ""}',
    r'{print match($0,/[0-9]+/),RSTART,RLENGTH;sub(/^[^ ]+/,"X");print}',
    r'{print gsub(/[[:space:]]+/,"."),$0}',
    r'NR==1{FS="e"}{print NF,$2}',
    r'BEGIN{while((getline x)>0){if(NR==2)continue;print NR,toupper(x)}}END{print NR,NF}',
    r'NR==1{getline;print $0,NR} NR==3{getline v;print v,$0,NR} END{print NF,NR}',
    r'NR==2{exit 7}END{print "done",NR}',
    r'BEGIN{print "one"}BEGIN{print "two"}END{print 3}END{print 4}',
    r'function fib(n){return n<2?n:fib(n-1)+fib(n-2)} BEGIN{print fib(10)}',
    r'function add(a,k,v, t){t=a[k]+v;a[k]=t;return t} BEGIN{t=77} '
    r'NF{print add(total,$1,$2)} END{print total["blue"],t}',
    r'function swap(a, i,j, t){t=a[i];a[i]=a[j];a[j]=t} '
    r'BEGIN{a[1]="a";a[2]="b";swap(a,1,2);print a[1],a[2]}',
    r'function f(x){if(x)return 0} BEGIN{print "<"f(0)">","<"f(1)">"}',
    r'function join(a,b) {return a b} {print join($2,$1)}',
]
FORMATS = [
    (["-F,", "{print NF,$1,$2,$NF}"], b"a,b,,c\n,a,\n\n,\n"),
    (["-F", "[:,]+", "{print NF,$1,$2,$NF}"], b"a,b::c\n::a,b,\n\n,,\n"),
    (["-F", "", "{print NF,$1,$2,$NF}"], b"abc\n\n1234"),
    (["-F", " ", "{print NF,$1,$2,$NF}"], b"   a \t\t b c  \n\t \n"),
    (["-v", "FS=:", "-vOFS=|", "{print $1,$2,$NF}"], b"a:b:c\na:b\n"),
    ([r'BEGIN{FS="[,:]+";RS=";+";OFS="|"} {print NF,$2,RT}'], b"a,b;;;c::d;zzz"),
    ([r'BEGIN{RS=""}{print NR,NF,$1,$NF,"<"RT">"}'], b"\n\none\ntwo\n\n\nthree \n\nfour\n"),
    ([r'BEGIN{RS=":"}{print NR,$0,length(RT)}'], b":a::b:"),
    ([r'BEGIN{RS="X+"}{print NR,length($0),length(RT)}'], b"a"*65535+b"XXXXbXXX"),
    ([r'{print NR,NF,length($0),length($2)}'], b"abc "+b"x"*130000+b"\na b\n"),
    ([r'{print NR,length($0),index($0,"b")}'], b"a\0b\nab\n"),
]


def samples(root, rows):
    for i, body in enumerate(SCALARS):
        yield f"scalar-{i}", ["BEGIN{" + body + "}"], b""
    for i, program in enumerate(RECORDS):
        yield f"records-{i}", [program], DATA
    for i, (args, data) in enumerate(FORMATS):
        yield f"separator-{i}", args, data
    (root / "a").write_bytes(b"one 1\ntwo 2\nthree 3")
    (root / "b").write_bytes(b"one 4\ntwo 5\n")
    (root / "empty").touch()
    (root / "head.awk").write_text("BEGIN {print label,ARGC,ARGV[2]}\n")
    (root / "tail.awk").write_text("{print label, FILENAME, FNR, NR, $1, $2}\n")
    (root / "io.awk").write_text(
        'BEGIN{f="tmpfile";print start>f;close(f);print "more">>f;close(f);'
        'while((getline v<f)>0)print v;print close(f)}\n')
    for i, args in enumerate([
        ["-vlabel=init", "-f", "head.awk", "-f", "tail.awk", "a", "label=next", "b"],
        ["{print FILENAME,FNR,NR,$0;nextfile}END{print NR}", "a", "empty", "b"],
        ["BEGIN{delete ARGV[1]}{print $1,NR,FILENAME}", "a", "b"],
        ["{print FNR,NR,FILENAME,$0}", "a", "-", "empty", "b"],
        ["-v", "start=ok", "-f", "io.awk"],
        ["{print $1}END{print FNR,NR,NF,$0}", "a", "empty"],
        ["{while ((getline line < \"b\")>0) print line;close(\"b\")}", "a"],
    ]):
        yield f"files-{i}", args, b"stdin 7\n"

    rnd = random.Random(427)
    with (root / "data").open("w", encoding="ascii", newline="\n") as out:
        for i in range(rows):
            out.write(f"{i},{rnd.randrange(-9999,10000)},{i % 37}\n")
        out.write("12,-9,0")  # partial final record
    (root / "fraction").write_text("a,3.125,1\nb,29x,2\nc,1E+2,3\n")
    (root / "boundary").write_text("a,9007199254740992,1\nb,1,2\nc,-9007199254740992,3")
    for i, program in enumerate([
        "END{print NR,FNR,NF,$0,length(RT)}",
        "{s+=$2}END{print s, NR}",
        "BEGIN{s=2}{s=$2+s;++n;v-=3}END{print n,s,v,NR,FNR,NF,$2,length(RT)}",
        "BEGIN{s=0.5}{s+=$2}END{print s}",
        "{s+=$2; a+=s}END{print a}",
        "{s+=$1;t-=$2;u+=$3}END{print s,t,u,NR,FNR}",
    ]):
        for tail in [[], ["fraction"], ["boundary"]]:
            yield f"reduction-{i}-{''.join(tail) or 'whole'}", ["-F,", program, "data", *tail], b""


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("hawk", type=Path)
    ap.add_argument("--gawk", default="gawk")
    ap.add_argument("--rows", type=int, default=200000)
    ap.add_argument("--only", default="", help="restrict test names by prefix")
    opts = ap.parse_args()
    ref = shutil.which(opts.gawk)
    if not ref or opts.rows < 0:
        ap.error("GNU awk must be available and --rows must be nonnegative")
    env = dict(os.environ, LC_ALL="C", HEME_AWK_PROBE="probe")
    for name in ("POSIXLY_CORRECT", "AWKPATH", "AWKLIBPATH"):
        env.pop(name, None)
    total = failures = 0
    with tempfile.TemporaryDirectory(prefix="heme-awk-") as tmp:
        root = Path(tmp)
        for label, args, stdin in samples(root, opts.rows):
            if not label.startswith(opts.only):
                continue
            total += 1
            outputs = []
            for executable in (Path(ref).resolve(), opts.hawk.resolve()):
                (root / "tmpfile").unlink(missing_ok=True)
                p = subprocess.run([executable, *args], cwd=root, input=stdin, env=env,
                                   capture_output=True, timeout=60)
                outputs.append((p.returncode, p.stdout, p.stderr))
            a, b = outputs
            if a != b or a[0] not in (0, 7) or a[2]:
                failures += 1
                print(f"{label} {args!r}", file=sys.stderr)
                for name, (status, out, err) in zip(("gawk", "hawk"), outputs):
                    print(f"  {name}: exit {status} out={out[:220]!r} err={err[:220]!r}", file=sys.stderr)
    if not total:
        ap.error("no matching tests")
    print(f"hawk vs gawk: {total - failures}/{total} matched")
    return int(failures != 0)


if __name__ == "__main__":
    sys.exit(main())
