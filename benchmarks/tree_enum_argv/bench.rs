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

fn main() {
    let arg = std::env::args().nth(1);
    if arg.is_none() { std::process::exit(1); }
    let depth: i32 = arg.unwrap().parse().unwrap();
    let t = build(depth);
    std::process::exit(sum_tree(&t) & 127);
}
