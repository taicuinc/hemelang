// Dispatch with zeroed flags. Discard the entire output on any error.
@group(0) @binding(1) var<storage, read_write> flags: atomic<u32>;

// Convert at runtime so constant folding cannot turn wrapping an i32 into
// a shader creation error.
fn signed_word(bits: u32) -> i32 {
  return bitcast<i32>(bits);
}

fn quotient(lhs: i32, rhs: i32) -> i32 {
  if (rhs == 0i) {
    atomicOr(&flags, 2u);
    return 0i;
  }
  if ((lhs == bitcast<i32>(0x80000000u)) && (rhs == -1i)) { return lhs; }
  return lhs / rhs;
}

fn remainder(lhs: i32, rhs: i32) -> i32 {
  if (rhs == 0i) {
    atomicOr(&flags, 2u);
    return 0i;
  }
  if (rhs == -1i) { return 0i; }
  return lhs % rhs;
}

fn ratio(lhs: f32, rhs: f32) -> f32 {
  if (rhs == 0.0f) {
    atomicOr(&flags, 8u);
    return 0.0f;
  }
  return lhs / rhs;
}

fn root(x: f32) -> f32 {
  if (x < 0.0f) {
    atomicOr(&flags, 8u);
    return 0.0f;
  }
  return sqrt(x);
}
