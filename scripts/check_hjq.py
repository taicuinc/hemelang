#!/usr/bin/env python3
"""Reproducible jq differential tests. Compare status and exact stdout."""
import argparse
import json
from pathlib import Path
import random
import subprocess
import tempfile


def corpus(seed, rows, escaped):
    rand = random.Random(seed)
    alphabet = 'abcabcx y,}:' + ('\\"☃🧭\0\n' if escaped else '')
    for i in range(rows):
        obj = {
            "i": i,
            "user": {"id": 2**52 + i, "name": "n" + str(i % 19)},
            "path": "".join(rand.choices(alphabet, k=rand.randrange(31))),
            "ms": rand.randrange(-3000, 3000),
            "status": rand.choice([200, 399, 400, 401, 404, 500, None, False, "other"]),
            "ok": rand.choice([True, False]),
            "meta": {"details": {"flag": i % 2 == 0}, "x": [i, False, {}, [], None]},
        }
        if i % 3 == 0:
            del obj["ms"]
        if i % 5 == 0:
            obj["user"] = None
        if i % 7 == 0:
            del obj["status"]
        if i % 11 == 0:
            obj["user"] = {"name": "n11"}
        if escaped:
            obj["cost"] = rand.random() * 1e-9
        rand_keys = list(obj)
        rand.shuffle(rand_keys)
        line = json.dumps({k: obj[k] for k in rand_keys}, ensure_ascii=i % 2 == 0,
                          separators=(',', ':') if i % 3 else None)
        yield line.encode() + (b'\n' if i % 9 else b' \r\n')


def examples():
    data = b'{"a":null,"b":"Hello!","d":[true,false,2],"x":{"a":11},"j":"1.00","foo":[1,2,3]}\n'
    for query in [
        '.', '.a,.b,.d[]', '.missing // "none"', '.x.a + .foo[1]', '.foo[0,2,-1]',
        '[(.foo|length), (.d[-2:]), (.b[1:3])]', '.x as $k | [$k.a, .b]',
        'if .a then 0 elif .x.a > 5 then 1 else 2 end',
        '(.x.a,.foo[0]) += 3', '.foo[] *= 4', '.foo |= map(.+2)', '.foo[5] = .b',
        '.foo |= (empty, [1])', '.x.b.c[1] = 7', '.b |= empty', '.a //= "abc"',
        '(.foo[] | select(.>1)) |= . * 3', 'del(.x,.foo[0,2])',
        'path(.x.a)', 'getpath(["foo", 2])', 'setpath(["x", "x"]; .x.a)',
        'delpaths([["foo",0],["a"]])', '[paths(scalars)]', '[.. | numbers]',
        'walk(if type=="string" then ascii_downcase else . end)',
        'keys, keys_unsorted', 'to_entries|from_entries', 'with_entries(.key |= ascii_upcase)',
        '.d | map(type)', 'map_values(select(.!=null))', '(.foo | add)', '.j|tonumber',
        '.b | contains("ell"),startswith("He"),endswith("lo!"),ltrimstr("He"),rtrimstr("!")',
        '.b | test("^h[ae]ll"; "i")', '{a, b, f: (.foo|add), y:.x.a}',
        '{(.b): .j, v: (.a, .b)}', '[.d[]|select(type=="boolean")|not]',
        '[.foo[] | select(.>1 and .<4)]', 'reduce .foo[] as $v (0; . + $v)',
        '[range(5;0;-2)]', '[limit(3;range(10000000))]', 'nth(2; .foo[])',
        '[first(.foo[]), last(.foo[])]', '[.[] | .a?]', '.foo | any(. > 1), all(. > 0)',
        '.foo | reverse, sort, unique', '.foo | [min,max]', 'has("b"),has("missing")',
        'try (1/0) catch "failed"', '[.a, .foo, .d, .x] | flatten',
        '[1,2,null,3] | join("/")', '[(1,2)+(3,4)]', '(.foo-[2]) + [0]',
        '{a:{c:1}} * {a:{b:2}}', '.b|explode|implode', '.b|@base64|@base64d',
        '[.j, .b, .a, .foo[2]] | @csv, @tsv', 'tojson|fromjson',
        '[1,2,3]|map(.*2)|add', '[[1,2],[],[3]]|transpose', '(.b|split("l"))',
        '(.b|indices("l"),index("l"),rindex("l"))', '.b | ascii_upcase, ascii_downcase',
    ]:
        yield ['-c', query], data
    mixed = '[{"k":2,"v":3},{"k":1,"v":4},{"k":2,"v":5},{"k":2,"v":1},{"v":7}]'
    for query in ['sort_by(.k)', 'sort_by(.k,.v)', 'unique_by(.k)', 'group_by(.k)',
                  'min_by(.k),max_by(.k)', 'group_by(.k)|map({k:.[0].k,total:map(.v)|add})']:
        yield ['-c', query], mixed.encode()
    for opt in ('-c', '-cS', '-a', '-cM', '--tab'):
        yield [opt, '.'], ('{"z":1,"🎈":"¡Hola!","a":[-0,0.00,2.0e-3,1E5,1e-6,1e-7,'
                           '1e1000,9007199254740993,2.2204460492503131E-16,'
                           '"\\ud83d\\udc0d","\\u0000"],"\\u007a":2}').encode()
    for query in ['sort', 'unique', 'group_by(type)']:
        yield ['-c', query], b'[{},null,true,"a",false,[1],2,1,-1,{"x":1},[1,2],{"a":1},[1],0.01,1e-2]'
    for query in ['length,utf8bytelength,explode', '.[1:-1]', 'indices("x")', 'split("")',
                  '@html,@uri,@base64', '@base64|@base64d', '[.]|@csv,@tsv', '@csv?']:
        yield ['-c', query], json.dumps("x✨y★‚ 🌍 /'\"x<&>\0").encode()
    yield ['-nc', '--arg', 's', 'ok', '--argjson', 'j', '[2,3]', '{$s, $j, named:$ARGS.named}'], b''
    yield ['-nrc', '--args', '$ARGS.positional[]', 'x', 'y'], b''
    yield ['-nrc', '--jsonargs', '$ARGS.positional', '1', 'false'], b''
    for option in ["length", "[.[]] | length", "map(. , .) | length",
                   "map(select(.)) | length", "[.[]|select(type==\"string\")]|length",
                   "map(empty)|length"]:
        for data in (b'', b'null\nfalse 2\n"t"\n{}\n []\n', b'{}\n{"bad":}'):
            yield ['-sce', option], data
    yield ['-c', '-s', 'map(.id)|add'], b'{"id":1}\n {\n"id":4 }{"id":2}'
    yield ['-c', '.'], b'\xef\xbb\xbf[1,2]{}true false"abc"null'
    yield ['-c', '.'], b' '*65535 + b'{"a":"'+b'z'*65526+b'\\u2603"}\n' + b'"s"\n1\n'
    yield ['-c', '.'], b'{} \n   \t\r\n'
    yield ['-c', '.'], b''
    for opt in ['-Rc', '-Rsc', '-Rj', '-Rs', '-Rr']:
        yield [opt, '.'], b'hello\nx\r\n\n' + b'1'*70000 + b'\nabc'
    for arg in ['null', 'true', 'false', 'empty', '1', 'false, 12', 'true, null']:
        yield ['-ne', arg], b''
    for query, value in [('.x', 'true'), ('.', '[1,]'), ('.', '{"a":}'), ('.', '"\\q"'),
                         ('.', '"\\ud800"'), ('not_a_builtin', '{}'), ('map(', '{}')]:
        yield ['-c', query], value.encode()


def cases(folder, args):
    if not args.projections_only:
        yield from examples()
    for escaped in (False, True):
        path = folder / ('escaped.json' if escaped else 'simple.json')
        path.write_bytes(b''.join(corpus(args.seed, args.rows, escaped)).rstrip(b'\r\n'))
        queries = [
            'select(.status >= 400) | {id: .user.id, path, ms}',
            'select(.ms < -12) | {p: .path, seq: .i, missing}',
            'select(.ok == true) | {u: .user.name, path, flag: .meta.details.flag}',
            'select(.user.name != "n11") | {num: .i, ok, code: .status}',
        ]
        if not args.projections_only:
            queries += ['.user.id', '.path', '.ok', '{i, path, ms}', '.user', '.',
                        'select(.ok) | .path', 'select(.ms >= 0 and .ok) | .i',
                        'select(.status == null) | .user.id', '.meta.details.flag',
                        '.user.id // -1', '.ms |= ((. // 0) + 1)']
        for query in queries:
            yield ['-c', query, str(path)], b''
        if not args.projections_only:
            for query in ['length', 'map(select(.status >= 400)) | length',
                          '[.[] | select(.ok and .ms > 0)] | length',
                          'map(.user.name) | length', 'map(.ok, .path)|length',
                          'map(select(.ms < 1e-999))|length']:
                yield ['-s', query, str(path)], b''
            yield ['-se', 'length', str(path), '-', str(path)], b'[1]\n"x"\n'
            yield ['-r', '.path', str(path)], b''
            yield ['-ec', '.ok', str(path)], b''
            yield ['-c', '--argjson', 'n', '100', 'select(.ms >= $n) | .i', str(path)], b''


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('hjq', type=Path)
    ap.add_argument('--reference', default='jq')
    ap.add_argument('--rows', type=int, default=12000)
    ap.add_argument('--seed', type=int, default=1408)
    ap.add_argument('--projections-only', action='store_true')
    args = ap.parse_args()
    passed = failed = 0
    with tempfile.TemporaryDirectory() as tmp:
        for arg, data in cases(Path(tmp), args):
            results = [subprocess.run([exe, *arg], input=data, capture_output=True, timeout=30)
                       for exe in (args.reference, args.hjq.resolve())]
            a, b = results
            if ((a.returncode, a.stdout) == (b.returncode, b.stdout) and
                    bool(a.stderr) == bool(b.stderr) and a.returncode >= 0):
                passed += 1
                continue
            failed += 1
            print("Mismatch", arg, "on", data[:48])
            i = next((i for i, (x, y) in enumerate(zip(a.stdout, b.stdout)) if x != y),
                     min(len(a.stdout), len(b.stdout)))
            for p in results:
                print(" ", p.returncode, p.stdout[max(0, i-18):i+60], p.stderr[:120])
    print(f"{passed} passed, {failed} failed")
    return int(failed != 0)


if __name__ == "__main__":
    raise SystemExit(main())
