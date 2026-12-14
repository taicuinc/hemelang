enum Tree {
    Leaf(i32),
    Node(Box<Tree>, Box<Tree>),
}

fn build(depth: i32) -> Box<Tree> {
    if depth == 0 {
        Box::new(Tree::Leaf(1))
    } else {
        Box::new(Tree::Node(build(depth - 1), build(depth - 1)))
    }
}

fn sum_tree(t: &Tree) -> i32 {
    match t {
        Tree::Leaf(x) => *x,
        Tree::Node(l, r) => sum_tree(l) + sum_tree(r),
    }
}

#[no_mangle]
pub extern "C" fn run(n: i32) -> i32 {
    sum_tree(&build(n)) & 127
}
