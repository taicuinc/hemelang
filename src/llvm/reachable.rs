//! Drops functions that nothing can call from the emitted IR. Every program
//! gets the whole runtime appended, so most modules use a small part of it.

use std::collections::{HashMap, HashSet};

/// The global names in a piece of IR. A name inside a string constant also
/// counts, which can only keep more than needed.
fn names(text: &str) -> impl Iterator<Item = &str> {
    text.split('@').skip(1).filter_map(|rest| {
        let len = match rest.strip_prefix('"') {
            Some(quoted) => quoted.find('"')? + 2,
            None => rest
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b'-'))
                .count(),
        };
        (len > 0).then(|| &rest[..len])
    })
}

/// Keeps functions with external linkage and everything they or a global
/// refer to. Unused declarations go too, so the driver can tell from the IR
/// which parts of the C runtime a program needs.
pub(super) fn prune(ir: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut functions: HashMap<&str, usize> = HashMap::new();
    let mut declarations: HashSet<usize> = HashSet::new();
    let mut queue: Vec<&str> = Vec::new();
    let mut rest = ir;
    while !rest.is_empty() {
        let line_end = rest.find('\n').map_or(rest.len(), |i| i + 1);
        let line = &rest[..line_end];
        let end = if line.starts_with("define ") {
            let end = rest.find("\n}\n").map_or(rest.len(), |i| i + 3);
            let name = names(line).next().expect("a function has a name");
            functions.insert(name, parts.len());
            if !line.starts_with("define internal ") {
                queue.push(name);
            }
            end
        } else {
            if line.starts_with("declare ") {
                declarations.insert(parts.len());
            } else {
                queue.extend(names(line));
            }
            line_end
        };
        parts.push(&rest[..end]);
        rest = &rest[end..];
    }

    let mut used = HashSet::new();
    while let Some(name) = queue.pop() {
        if used.insert(name)
            && let Some(&index) = functions.get(name)
        {
            queue.extend(names(parts[index]));
        }
    }
    let dead: HashSet<usize> =
        functions.iter().filter(|(name, _)| !used.contains(*name)).map(|(_, &i)| i).collect();
    parts
        .iter()
        .enumerate()
        .filter(|(i, part)| {
            !dead.contains(i)
                && !(declarations.contains(i) && names(part).next().is_some_and(|n| !used.contains(n)))
        })
        .map(|(_, part)| *part)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::prune;

    #[test]
    fn keeps_exactly_what_the_program_can_reach() {
        let ir = "@table = internal global void ()* @from_global\n\
            declare void @used()\n\
            declare void @unused()\n\
            define internal void @from_global() {\n  ret void\n}\n\
            define internal void @\"odd name\"() {\n  call void @used()\n  ret void\n}\n\
            define internal void @cycle_a() {\n  call void @cycle_b()\n  ret void\n}\n\
            define internal void @cycle_b() {\n  call void @cycle_a()\n  ret void\n}\n\
            define i32 @main() {\n  call void @\"odd name\"()\n  ret i32 0\n}\n";
        let out = prune(ir);
        for kept in ["@table", "declare void @used()", "@from_global() {", "@\"odd name\"() {", "@main() {"] {
            assert!(out.contains(kept), "missing {kept}\n{out}");
        }
        assert!(!out.contains("cycle") && !out.contains("unused"), "{out}");
        assert_eq!(prune(&out), out);
    }
}
