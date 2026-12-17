use heme::compiler::{diagnostics::check_source, ownership::Policy};
use heme::llvm::write_llvm_executable;
use std::{fs, path::Path, process::Command};

fn build(name: &str, source: &str, strict: bool) -> String {
    let checked = check_source(Path::new("math.heme"), source).unwrap();
    if strict {
        checked
            .enforce(&Policy {
                strict: true,
                ..Policy::default()
            })
            .unwrap();
    }
    let dir = std::env::temp_dir().join(format!("heme-{name}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let bin = dir.join("run");
    write_llvm_executable(&checked.module, &bin).unwrap();
    let ir = fs::read_to_string(bin.with_extension("ll")).unwrap();
    let status = Command::new(&bin).status().unwrap();
    fs::remove_dir_all(&dir).unwrap();
    assert!(status.success(), "{status}");
    ir
}

#[test]
fn all_simd_tails_and_unaligned_subranges_match_scalar_bits() {
    let mut code = String::from(
        r#"
    fn compute(n:i32, start:i32)->i64 {
        let x=array(n+7,0f32);
        let mut a=x;
        let mut b=array(n+7,0.0);
        let mut out=array(n+7,-0f32);
        let mut wide=array(n+7,-0.0);
        for i in 0..len(a) {
            a[i]=f32((i*1831+331)%401-200)/13f32;
            b[i]=f64((i*4521+743)%487-243)/15.0;
        }
        let scale=0.079f32;
        let mut j=start;
        while j<n {
            out[j+1] = -(a[3+j]*scale + a[j]/0.7f32) - 3f32;
            j+=1;
        }
        let mut t=start;
        while t<n {
            wide[t+2] = -(b[4+t]*0.117 + b[t]/0.3) - 1.0;
            t+=1;
        }
        let mut h=0i64;
        for i in 0..len(a) {
            h=h*31i64+i64(f32_bits(out[i]));
            h=h*31i64+f64_bits(wide[i]);
        }
        h
    }
    fn main()->i32 {
    "#,
    );
    let a = |i: i32| ((i * 1831 + 331) % 401 - 200) as f32 / 13.0;
    let b = |i: i32| ((i * 4521 + 743) % 487 - 243) as f64 / 15.0;
    for n in 0..=72 {
        let start = n % 5;
        let mut h = 0i64;
        for i in 0..n + 7 {
            let x = if (start..n).contains(&(i - 1)) {
                -(a(i + 2) * 0.079 + a(i - 1) / 0.7) - 3.0
            } else {
                -0.0
            };
            let y = if (start..n).contains(&(i - 2)) {
                -(b(i + 2) * 0.117 + b(i - 2) / 0.3) - 1.0
            } else {
                -0.0
            };
            h = h.wrapping_mul(31).wrapping_add(x.to_bits() as i32 as i64);
            h = h.wrapping_mul(31).wrapping_add(y.to_bits() as i64);
        }
        code.push_str(&format!(
            "if compute({n},{start}) != {h}i64 {{ return {}; }}\n",
            n + 1
        ));
    }
    code.push_str("0 }");
    let ir = build("lanes", &code, true);
    assert!(ir.contains("fmul <16 x float>") && ir.contains("fdiv <8 x double>"));
}

#[test]
fn overlapping_offset_reads_fall_back_to_the_original_loop() {
    let ir = build(
        "overlap",
        r#"
      fn shift(dst:[mut f32],src:[f32], n:i32)->unit {
        let mut out=dst;
        let mut i=1;
        while i<n { out[i] = src[i-1] + 1f32; i+=1; }
      }
      fn main()->i32 {
        let xs=array(129,0f32);
        let alias=xs;
        shift(xs,alias,len(xs));
        for i in 0..len(xs) { if xs[i]!=f32(i) {return 1;} }
        0
      }
    "#,
        false,
    );
    assert!(ir.contains("simd.pre") && ir.contains("icmp ne i8*"));
}

#[test]
fn checked_matrix_shapes_multiple_rhs_and_both_precisions() {
    let mut code = include_str!("../examples/matrix.heme").replace("fn main()", "fn base()");
    code.push_str(
        r#"
    fn error_code(e:MatrixError)->i32 {
      match e {
        MatrixError::InvalidShape=>{1}
        MatrixError::Incompatible=>{2}
        MatrixError::TooLarge=>{3}
        MatrixError::Singular=>{4}
        MatrixError::NonFinite=>{5}
      }
    }
    fn check32(m:Matrix32Result)->i32 {
      match m { Matrix32Result::Ok(x)=>{0} Matrix32Result::Err(e)=>{error_code(e)} }
    }
    fn check64(m:Matrix64Result)->i32 {
      match m { Matrix64Result::Ok(x)=>{0} Matrix64Result::Err(e)=>{error_code(e)} }
    }
    fn test_error_paths()->bool {
      if check32(matrix32(0,1,[0f32]))!=1 || check64(identity64(46341))!=3 {return false;}
      if check32(matrix32(65536,65536,array(0,0f32)))!=1 {return false;}
      let a:Matrix32={rows:50000,cols:1,data:array(50000,0f32)};
      let b:Matrix32={rows:1,cols:50000,data:array(50000,0f32)};
      if check32(matmul32(a,b))!=3 || check32(matadd32(a,b))!=2 {return false;}
      let bad:Matrix64={rows:1,cols:1,data:[f64_from_bits(0x7ff0000000000000i64)]};
      let x:Matrix64={rows:1,cols:1,data:[0.5]};
      check64(solve64(bad,x))==5 && check64(solve64(x,bad))==5
    }
    fn test_matrix64()->bool {
      let a:Matrix64={rows:3,cols:3,data:[1.0,2.0,4.0,4.0,0.0,1.0,0.0,5.0,6.0]};
      let b:Matrix64={rows:3,cols:2,data:[3.0,2.0,9.0,-2.0,-3.0,7.0]};
      match solve64(a,b) {
        Matrix64Result::Err(e)=>{false}
        Matrix64Result::Ok(x)=>{
          match matmul64(a,x) {
            Matrix64Result::Err(e)=>{false}
            Matrix64Result::Ok(y)=>{
              for i in 0..6 {
                if !(matrix_abs(y.data[i]-b.data[i])<1e-12) {return false;}
              }
              b.data[0]==3.0 && a.data[0]==1.0
            }
          }
        }
      }
    }
    fn test_transpose()->bool {
      let a:Matrix64={rows:2,cols:3,data:[1.0,2.0,3.0,4.0,5.0,6.0]};
      match transpose64(a) {
        Matrix64Result::Err(e)=>{false}
        Matrix64Result::Ok(x)=>{
          match matadd64(x,x) {
            Matrix64Result::Ok(y)=>{y.rows==3 && y.cols==2 && y.data[1]==8.0 && y.data[4]==6.0}
            Matrix64Result::Err(e)=>{false}
          }
        }
      }
    }
    fn test_columns()->bool {
      let mut x=array(7*9,0f32);
      let mut y=array(9*35,0f32);
      for i in 0..len(x) { x[i]=f32((i*7)%23-13)/9f32; }
      for i in 0..len(y) { y[i]=f32((i*13)%31-17)/11f32; }
      let a:Matrix32={rows:7,cols:9,data:x};
      let b:Matrix32={rows:9,cols:35,data:y};
      match matmul32(a,b) {
        Matrix32Result::Err(e)=>{false}
        Matrix32Result::Ok(c)=>{
          for i in 0..7 {
            for j in 0..35 {
              let mut v=0f32;
              for k in 0..9 { v+=a.data[i*9+k]*b.data[k*35+j]; }
              if f32_bits(c.data[i*35+j]) != f32_bits(v) {return false;}
            }
          }
          true
        }
      }
    }
    fn main()->i32 {
      if base()!=0 {return 1;}
      if !test_error_paths() {return 2;}
      if !test_matrix64() {return 3;}
      if !test_transpose() {return 4;}
      if !test_columns() {return 5;}
      0
    }
    "#,
    );
    let ir = build("matrix", &code, true);
    assert!(ir.contains("fmul <16 x float>"));
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new(env!("CARGO_BIN_EXE_heme"))
        .args(["test", "-", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(code.as_bytes())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
}

#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_simd_groups_cover_the_vector_prefix_and_scalar_remainder() {
    let lean = Command::new(std::env::var_os("LEAN").unwrap_or_else(|| "lean".into()))
        .current_dir("proofs")
        .args(["-DwarningAsError=true", "--run", "Simd.lean"])
        .output()
        .unwrap();
    assert!(lean.status.success(), "{lean:?}");
    let checked = check_source(
        Path::new("matrix.heme"),
        include_str!("../examples/matrix.heme"),
    )
    .unwrap();
    let ir = heme::llvm::compile_llvm_ir(&checked.module).unwrap();
    let mut count = 0;
    for line in String::from_utf8(lean.stdout).unwrap().lines() {
        let row: Vec<usize> = line
            .split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect();
        let &[width, n, full, tail] = row.as_slice() else {
            panic!("{line}")
        };
        if n == 0 {
            assert!(
                ir.lines()
                    .any(|s| s.contains(" = udiv i64 ") && s.ends_with(&format!(", {width}")))
            );
        }
        assert_eq!(full, n & !(width - 1));
        assert_eq!(tail, n % width);
        count += 1;
    }
    assert_eq!(count, 148);
}
