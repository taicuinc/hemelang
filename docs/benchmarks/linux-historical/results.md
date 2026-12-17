# Archived Linux comparison

The table below comes from the x86-64 Linux VM measurements recorded in
`PROGRESS.md` at `a114abc`. It contains ten reported time pairs. The raw
samples and executable hashes are unavailable. Later single runs found
some regular expressions faster in `bfd`. These numbers cannot predict
current performance on macOS or Linux.

| workload | Heme | Blood | ratio |
|---|---:|---:|---:|
| `hgrep` files-with-matches | 47.01 ms | 50.83 ms | 1.08× faster |
| `hgrep` count | 53.05 ms | 66.47 ms | 1.25× faster |
| `hfd` synthetic all | 18.80 ms | 20.43 ms | 1.09× faster |
| `hfd` Cargo all | 17.34 ms | 18.31 ms | 1.06× faster |
| `hfd` Cargo extension | 17.08 ms | 18.74 ms | 1.10× faster |
| `hdu` synthetic | 34.93 ms | 51.16 ms | 1.46× faster |
| `hdu` Cargo | 17.23 ms | 24.35 ms | 1.41× faster |
| `hawk` sum column | 198.69 ms | 1250.12 ms | 6.29× faster |
| `hawk` count records | 127.77 ms | 528.50 ms | 4.14× faster |
| `hjq` select/project | 40.33 ms | 106.80 ms | 2.65× faster |
