use super::eval::Limits;
use super::motion::{self as m, Ease};
use super::*;
use crate::protein::{Snapshot, Structure};
use crate::render::{Appearance, Camera, Coloring, Palette, Repr, Style};
use std::sync::Arc;
use std::time::Duration;

fn sample(name: &str) -> Structure {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("samples")
        .join(name);
    crate::formats::load_bytes(name, std::fs::read(path).unwrap()).unwrap()
}

fn set_of(s: Structure) -> Set {
    let home = Camera::frame(&s);
    Set {
        structure: Arc::new(s),
        home,
        now: home,
    }
}

fn crambin() -> Set {
    set_of(sample("1crn.pdb.gz"))
}

fn play_in(set: &Set, text: &str) -> Result<Played, Fault> {
    run(text, set, Limits::default(), &AtomicBool::new(false))
}

fn play(text: &str) -> Timeline {
    play_in(&crambin(), text).unwrap().timeline
}

/// What a script prints.
fn says(text: &str) -> String {
    match play_in(&crambin(), text) {
        Ok(p) => p.printed.join("\n"),
        Err(e) => panic!("{e}\n{text}"),
    }
}

fn fault(text: &str) -> (usize, String) {
    match play_in(&crambin(), text) {
        Ok(p) => panic!("no fault, and it says {:?}:\n{text}", p.printed),
        Err(e) => (e.line, e.message),
    }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6 * b.abs().max(1.0)
}

fn close(a: [f64; 3], b: [f64; 3], by: f64) -> bool {
    m::length(m::sub(a, b)) < by
}

// -- the language -----------------------------------------------------------

#[test]
fn it_reckons_as_python_does() {
    // Each answer is what Python 3 prints for the same line.
    for (text, want) in [
        ("1 + 2 * 3 - 4 / 2", "5.0"),
        (
            "7 // 2, -7 // 2, 7 % 3, -7 % 3, 7 % -3",
            "(3, -4, 1, 2, -2)",
        ),
        ("7.5 // 2, -7.5 % 2", "(3.0, 0.5)"),
        (
            "2 ** 10, 2 ** -1, -2 ** 2, 2 ** 3 ** 2",
            "(1024, 0.5, -4, 512)",
        ),
        ("(1 + 2) * 3, 10 - 4 - 3, 100 / 10 / 5", "(9, 3, 2.0)"),
        (
            "1 < 2 < 3, 1 < 3 < 2, 1 == 1.0, 3 != 4",
            "(True, False, True, True)",
        ),
        ("not True or True and False", "False"),
        ("0 or 'x', 1 and 2, None or 0", "('x', 2, 0)"),
        ("1 if 0 else 2", "2"),
        (
            "'ab' + 'c' * 3, 'b' in 'abc', 4 not in [1, 2]",
            "('abccc', True, True)",
        ),
        (
            "[1, 2] + [3], [0] * 3, (1,)",
            "([1, 2, 3], [0, 0, 0], (1,))",
        ),
        (
            "[1, 2, 3, 4][1:3], [1, 2, 3][::-1], 'hello'[-3:]",
            "([2, 3], [3, 2, 1], 'llo')",
        ),
        ("[x * x for x in range(6) if x % 2]", "[1, 9, 25]"),
        (
            "list(range(5, 0, -2)), len(range(0, 10, 3))",
            "([5, 3, 1], 4)",
        ),
        (
            "round(2.5), round(3.5), round(2.675, 1), int(-2.7)",
            "(2, 4, 2.7, -2)",
        ),
        (
            "min(3, 1, 2), max([4, 9]), sum([1, 2.5]), abs(-3)",
            "(1, 9, 3.5, 3)",
        ),
        (
            "sorted([3, 1, 2]), sorted('bca', reverse=True)",
            "([1, 2, 3], ['c', 'b', 'a'])",
        ),
        (
            "sorted([[2, 'a'], [1, 'b']], key=lambda p: p[0])",
            "[[1, 'b'], [2, 'a']]",
        ),
        (
            "list(enumerate('ab')), list(zip([1, 2], [3, 4]))",
            "([(0, 'a'), (1, 'b')], [(1, 3), (2, 4)])",
        ),
        ("{'a': 1, 'b': 2}['b'], 'a' in {'a': 1}", "(2, True)"),
        (
            "math.sqrt(16), sqrt(2) ** 2 > 1.99, hypot(3, 4)",
            "(4.0, True, 5.0)",
        ),
        ("degrees(pi), radians(180) == pi", "(180.0, True)"),
        ("1e3, 1_000, .5, 1.5e-3", "(1000.0, 1000, 0.5, 0.0015)"),
        (
            "'a,b'.split(','), '-'.join(['x', 'y']), ' q '.strip()",
            "(['a', 'b'], 'x-y', 'q')",
        ),
    ] {
        assert_eq!(says(&format!("print(({text}))")), want, "{text}");
    }
    assert_eq!(
        says("x = 3.14159\nprint(f'{x:.2f} {x} {{}} {1 + 1:03d} {\"q\"}', 'and', 2)"),
        "3.14 3.14159 {} 002 q and 2"
    );
}

#[test]
fn blocks_loops_and_functions() {
    let text = r#"
import math
def fib(n):
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)

def greet(name, sign="!", *_) if False else None
"#;
    assert_eq!(fault(text).0, 8);
    let text = r#"
import math

def fib(n):
    # a comment, and an empty line

    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)

def greet(name, sign="!"):
    """What it does."""
    return name + sign

total = 0
for i in range(10):
    if i == 3: continue
    if i == 8:
        break
    elif i % 2 == 0:
        total += i
    else:
        pass

n = 27
steps = 0
while n != 1:
    n = n // 2 if n % 2 == 0 else 3 * n + 1
    steps += 1

def count():
    global total
    total += 100
count()

grid = [[0] * 3 for _ in range(2)]
grid[1][2] = 5
grid[0][0] += 7
a, (b, c) = 1, (2, 3)
a, b = b, a
add = lambda x, y=10: x + y
long = (1 +
        2)
print(fib(15), greet("hi"), greet(sign="?", name="ho"))
print(total, steps, grid, a, b, c, add(1), add(1, 2), long)
for name, value in {"x": 1, "y": 2}.items(): print(name, value)
"#;
    assert_eq!(
        says(text),
        "610 hi! ho?\n112 111 [[7, 0, 0], [0, 0, 5]] 2 1 3 11 3 3\nx 1\ny 2"
    );
    // A list's own name does not leak, and lists are shared as Python's are.
    assert_eq!(
        says("x = 9\ny = [x for x in range(3)]\nz = y\nz.append(7)\nprint(x, y)"),
        "9 [0, 1, 2, 7]"
    );
    // A function inside another sees what is round it.
    assert_eq!(
        says("def outer(k):\n    def inner(n):\n        return 0 if n == 0 else k + inner(n - 1)\n    return inner(3)\nprint(outer(5))"),
        "15"
    );
    // Lines may end as they do on Windows.
    assert_eq!(says("if 1:\r\n    print('a')\r\nprint('b')\r\n"), "a\nb");
}

#[test]
fn points_add_up() {
    assert_eq!(
        says("v = vec(1, 2, 3)\nprint(v + [1, 1, 1], 2 * v, v / 2, -v, v.z, v[0], v - v)"),
        "vec(2.0, 3.0, 4.0) vec(2.0, 4.0, 6.0) vec(0.5, 1.0, 1.5) vec(-1.0, -2.0, -3.0) 3.0 1.0 vec(0.0, 0.0, 0.0)"
    );
    assert_eq!(
        says("x = vec(1, 0, 0)\ny = vec(0, 1, 0)\nprint(cross(x, y), dot(x, y), length(vec(3, 4, 0)), unit(vec(0, 0, 9)), lerp(x, y, 0.5))"),
        "vec(0.0, 0.0, 1.0) 0.0 5.0 vec(0.0, 0.0, 1.0) vec(0.5, 0.5, 0.0)"
    );
}

#[test]
fn a_mistake_is_told_with_its_line() {
    for (text, line, part) in [
        ("x = 1\nif x = 1:\n    pass", 2, "“==” compares"),
        ("if True:\nhold(1)", 2, "indented block"),
        ("hold(1)\n  hold(1)", 2, "indented"),
        ("if 1:\n    hold(1)\n  hold(1)", 3, "indentation"),
        ("orbit(90", 1, "never closed"),
        ("x = [1, 2)", 1, "closes the “[”"),
        ("print('abc)", 1, "never closed"),
        ("\n\nfoo()", 3, "there is no “foo”"),
        ("orbitt(90)", 1, "did you mean “orbit”"),
        (
            "orbit(degree=90)",
            1,
            "it takes degrees, seconds, ease, axis",
        ),
        ("orbit(90, 2, 'y', 4)", 1, "given too much"),
        ("orbit(90, 2, ease='bouncy')", 1, "“ease” is"),
        ("orbit('fast')", 1, "“degrees” is a number, not text"),
        ("hold(-1)", 1, "zero or more"),
        ("x = 1 / 0", 1, "divides by zero"),
        ("x = [1][3]", 1, "there is no item 3"),
        ("x = 'a' + 1", 1, "text + a number"),
        ("def f(a):\n    return a\nf()", 3, "needs “a”"),
        ("x = 1\ndef f():\n    x += 1\nf()", 3, "global x"),
        ("import os", 1, "no “os”"),
        ("open('/etc/passwd')", 1, "there is no “open”"),
        ("class A: pass", 1, "no “class”"),
        ("focus('chain Q')", 1, "matches no atoms"),
        ("focus('chian A')", 1, "chian"),
        ("show('save /tmp/x.png')", 1, "not about how things look"),
        ("show('movie /tmp/x.mp4')", 1, "not about how things look"),
        ("show('run x')", 1, "not about how things look"),
        ("show('colr chain')", 1, "did you mean “color”"),
        ("frames()", 1, "one frame"),
        ("fov(200)", 1, "from 1 to 150"),
        ("zoom(0)", 1, "over zero"),
        ("break", 1, "not in a loop"),
        ("return 1", 1, "not in a function"),
        ("with 3:\n    pass", 1, "together"),
        ("9 ** 99", 1, "too large"),
        ("x = 99999999999999999999", 1, "too large"),
        ("f'{1'", 1, "never closed"),
        ("x = f'''\n{\n1 +}'''", 2, "ends too soon"),
        ("sqrt(-1)", 1, "no answer"),
        ("look([0,0,0], [0,0,0])", 1, "the same"),
        ("x = $", 1, "means nothing"),
    ] {
        let (l, m) = fault(text);
        assert_eq!(l, line, "{m}\n{text}");
        assert!(m.contains(part), "{m}\n{text}");
    }
    assert_eq!(
        Fault::new(3, "there is no “x”").to_string(),
        "line 3: there is no “x”"
    );
}

#[test]
fn a_loop_without_an_end_stops() {
    let begun = std::time::Instant::now();
    for text in [
        "while True:\n    pass",
        "while 1:\n    x = [1, 2, 3]",
        "while 1:\n    hold(0)",
        "for i in range(10 ** 18):\n    x = i",
    ] {
        let (_, m) = fault(text);
        assert!(m.contains("too long") || m.contains("memory"), "{m}");
    }
    // And one that eats memory, before it has eaten much.
    for text in [
        "x = 'a'\nwhile True:\n    x = x + x",
        "x = [0]\nwhile True:\n    x += x",
        "x = [0] * 10 ** 12",
        "x = list(range(10 ** 12))",
        "x = 'abc' * 10 ** 15",
        "x = []\nwhile True:\n    x.append([x, x])",
        "x = [2] * 1000\nwhile True:\n    y = x * 1000",
        "def f():\n    return [f]\nx = []\nwhile True:\n    x = [x]",
        "while True:\n    orbit(1, 0.001)",
        "while True:\n    show('cartoon')",
        "while True:\n    caption('x' * 400)",
        "while True:\n    print('x' * 1000)",
        "while True:\n    x = lambda: 1",
    ] {
        let (_, m) = fault(text);
        assert!(
            m.contains("memory") || m.contains("too long") || m.contains("at most"),
            "{m}\n{text}"
        );
    }
    assert!(begun.elapsed() < Duration::from_secs(60));
}

#[test]
fn nesting_without_an_end_stops_too() {
    let (_, m) = fault("def f(n):\n    return f(n + 1)\nf(0)");
    assert!(m.contains("too deep"), "{m}");
    let (_, m) = fault("def f(n):\n    if n:\n        for i in [1]:\n            with together():\n                f([f(n)])\nf(1)");
    assert!(m.contains("too deep"), "{m}");
    for text in [
        format!("x = {}1{}", "(".repeat(5000), ")".repeat(5000)),
        format!("x = {}1", "-".repeat(5000)),
        format!("x = {}1", "not ".repeat(5000)),
        format!("x = 1{}", " + 1".repeat(100_000)),
        format!("x = 1{}", "[0]".repeat(5000)),
        (0..200).map(|i| " ".repeat(i) + "if 1:\n").collect(),
        format!("x = {}1{}", "[".repeat(5000), "]".repeat(5000)),
        format!("x = 2{}", " ** 2".repeat(5000)),
        format!("x = {}1", "lambda: ".repeat(5000)),
        format!("x = {}1", "1 if 1 else ".repeat(5000)),
    ] {
        let (_, m) = fault(&text);
        assert!(m.contains("too deep") || m.contains("too long"), "{m}");
    }
    // Deep things are written out, compared and let go of without trouble.
    says("x = []\nfor i in range(100000):\n    x = [x]\nprint(x)\ny = []\ny.append(y)\nprint(y)");
    let (_, m) =
        fault("x = []\ny = []\nfor i in range(1000):\n    x = [x]\n    y = [y]\nprint(x == y)");
    assert!(m.contains("nested"), "{m}");
}

#[test]
fn a_script_is_stopped_from_outside() {
    let stop = Arc::new(AtomicBool::new(false));
    let limits = Limits {
        steps: u64::MAX,
        bytes: usize::MAX,
        time: Duration::from_secs(60),
        ..Limits::default()
    };
    let flag = stop.clone();
    let set = crambin();
    let t = std::thread::spawn(move || run("while True:\n    pass", &set, limits, &flag));
    std::thread::sleep(Duration::from_millis(50));
    let asked = std::time::Instant::now();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let e = t.join().unwrap().unwrap_err();
    assert_eq!(e.message, "stopped");
    assert!(asked.elapsed() < Duration::from_millis(500));
    // Or by the clock.
    let limits = Limits {
        time: Duration::from_millis(50),
        ..limits
    };
    let e = run(
        "while True:\n    pass",
        &crambin(),
        limits,
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(e.message.contains("seconds"), "{e}");
}

#[test]
fn chance_is_the_same_every_time() {
    let text = "print(random(), randint(1, 6), uniform(2, 3), choice('abc'))\nseed(7)\nprint(random.random())";
    let once = says(text);
    assert_eq!(once, says(text));
    let first: f64 = once.split(' ').next().unwrap().parse().unwrap();
    // SplitMix64 from zero: 0xe220a8397b1dcdaf, by its authors' test.
    assert!((first - 0xe220a8397b1dcdafu64 as f64 / 2f64.powi(64)).abs() < 1e-12);
    let all = says("all = [randint(1, 6) for _ in range(2000)]\nfor n in range(1, 7):\n    print(len([x for x in all if x == n]))");
    for (n, k) in all.lines().enumerate() {
        let k: usize = k.parse().unwrap();
        assert!((230..440).contains(&k), "{} came {k} times", n + 1);
    }
}

// -- time -------------------------------------------------------------------

#[test]
fn easing_by_known_values() {
    for (e, quarter, half, most) in [
        (Ease::Linear, 0.25, 0.5, 0.75),
        (Ease::In, 0.0625, 0.25, 0.5625),
        (Ease::Out, 0.4375, 0.75, 0.9375),
        (Ease::InOut, 0.15625, 0.5, 0.84375),
    ] {
        for (t, want) in [
            (0.0, 0.0),
            (0.25, quarter),
            (0.5, half),
            (0.75, most),
            (1.0, 1.0),
        ] {
            assert!((e.at(t) - want).abs() < 1e-12, "{e:?} at {t}");
        }
    }
}

#[test]
fn moves_follow_one_another_or_go_together() {
    let t = play(
        "orbit(90, 2)\nhold(1)\nwith together():\n    orbit(90, 4)\n    zoom(2, 1)\nhold(0.5)",
    );
    assert!(near(t.length, 7.5));
    let spans: Vec<(f64, f64)> = t.moves.iter().map(|m| (m.from, m.to)).collect();
    assert_eq!(spans, [(0.0, 2.0), (3.0, 7.0), (3.0, 4.0)]);
    // Blocks inside blocks, and a function as one thing among several.
    let t = play(
        "def two():\n    orbit(10, 1)\n    orbit(10, 1)\n\nwith together():\n    two()\n    zoom(2, 0.5)\n    with sequence():\n        hold(1)\n        roll(5, 3)\nhold(1)",
    );
    let spans: Vec<(f64, f64)> = t.moves.iter().map(|m| (m.from, m.to)).collect();
    assert_eq!(spans, [(0.0, 1.0), (1.0, 2.0), (0.0, 0.5), (1.0, 4.0)]);
    assert!(near(t.length, 5.0));
    assert_eq!(
        says("hold(2)\nprint(now())\nwhile now() < 5: hold(1)\nprint(now())"),
        "2.0\n5.0"
    );
}

fn angle_from(t: &Timeline, at: f64) -> f64 {
    // How far the view has turned about its upright, by its first row.
    let (a, b) = (t.view(0.0).orient, t.view(at).orient);
    let (c, s) = (m::dot(a[0], b[0]), m::dot(a[2], b[0]));
    (-s).atan2(c).to_degrees()
}

#[test]
fn a_turn_goes_the_way_asked_all_the_way() {
    let t = play("orbit(270, 3, ease='linear')");
    for (at, want) in [
        (1.0, 90.0),
        (1.5, 135.0),
        (2.5, 225.0 - 360.0),
        (3.0, 270.0 - 360.0),
    ] {
        assert!(
            (angle_from(&t, at) - want).abs() < 1e-6,
            "{at}: {}",
            angle_from(&t, at)
        );
    }
    let t = play("orbit(-180, 2, ease='linear')");
    assert!((angle_from(&t, 1.0) + 90.0).abs() < 1e-6);
    // Three times round ends where it began.
    let t = play("orbit(1080, 9)");
    let (a, b) = (t.view(0.0).orient, t.view(9.0).orient);
    assert!((0..3).all(|i| close(a[i], b[i], 1e-9)));
    // And the same way as the console's `turn y` and the film's.
    let t = play("orbit(40, 1)");
    let mut cam = crambin().now;
    cam.rotate(40f32.to_radians(), 0.0);
    let got = t.at(1.0, (400, 300), 1).camera.orientation;
    for (a, b) in got.iter().flatten().zip(cam.orientation.iter().flatten()) {
        assert!((a - b).abs() < 1e-5);
    }
    let film = crate::movie::turned(
        &crambin().now,
        crate::movie::Axis::Vertical,
        40f32.to_radians(),
    );
    for (a, b) in got.iter().flatten().zip(film.orientation.iter().flatten()) {
        assert!((a - b).abs() < 1e-5);
    }
}

#[test]
fn zoom_is_even_in_ratio_and_exact_at_its_ends() {
    let t = play("zoom(4, 2, ease='linear')\nzoom(0.25, 2)");
    let at = |s: f64| t.at(s, (400, 300), 1).camera.zoom as f64;
    assert!((at(1.0) - 2.0).abs() < 1e-6);
    assert!((at(0.5) - 2f64.sqrt()).abs() < 1e-6);
    assert!((at(2.0) - 4.0).abs() < 1e-6);
    assert!((at(4.0) - 1.0).abs() < 1e-6);
}

#[test]
fn a_view_aimed_at_is_hit() {
    let t = play("orbit(77, 0)\nroll(31, 0)\nlook([30, -20, 55], [4, 5, 6], 3, up=[0, 1, 0], fov=48)\nhold(1)");
    for at in [3.0, 3.5, 4.0, 99.0] {
        let v = t.view(at);
        assert!(close(v.eye(), [30.0, -20.0, 55.0], 1e-9), "{:?}", v.eye());
        assert_eq!(v.target, [4.0, 5.0, 6.0]);
        assert!((v.lens - 24f64.to_radians().tan()).abs() < 1e-15);
        let ahead = m::unit(m::sub([4.0, 5.0, 6.0], [30.0, -20.0, 55.0])).unwrap();
        assert!(close(v.orient[2], ahead.map(|x| -x), 1e-12));
        // Upright: nothing of the world's upright goes across.
        assert!(v.orient[0][1].abs() < 1e-12 && v.orient[1][1] > 0.0);
    }
    // The last moment before is next to it: no jump at the end.
    assert!(close(t.view(2.999).eye(), t.view(3.0).eye(), 0.1));
    // Half way is a rotation, by half the angle.
    let (a, b, h) = (t.view(0.0).orient, t.view(3.0).orient, t.view(1.5).orient);
    for i in 0..3 {
        for j in 0..3 {
            let d = m::dot(h[i], h[j]) - (i == j) as u8 as f64;
            assert!(d.abs() < 1e-12);
        }
    }
    let angle =
        |a: &m::M, b: &m::M| (((0..3).map(|i| m::dot(a[i], b[i])).sum::<f64>() - 1.0) / 2.0).acos();
    assert!((angle(&a, &h) - angle(&a, &b) / 2.0).abs() < 1e-9);
}

#[test]
fn half_a_turn_between_two_views_is_still_a_rotation() {
    let a = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for b in [
        [[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]],
        [[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]],
        [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]],
    ] {
        let h = m::slerp(&a, &b, 0.5);
        for (i, row) in h.iter().enumerate() {
            assert!((m::length(*row) - 1.0).abs() < 1e-12);
            assert!(m::dot(*row, h[(i + 1) % 3]).abs() < 1e-12);
        }
        let on = m::slerp(&a, &b, 0.999_999_9);
        assert!((0..3).all(|i| close(on[i], b[i], 1e-5)), "{on:?}");
        assert_eq!(m::slerp(&a, &b, 1.0), b);
    }
}

#[test]
fn two_at_once_add_up() {
    let both = play("with together():\n    orbit(60, 2)\n    zoom(3, 2)");
    let (one, two) = (play("orbit(60, 2)"), play("zoom(3, 2)"));
    for k in 0..=8 {
        let t = k as f64 / 4.0;
        assert_eq!(both.view(t).orient, one.view(t).orient);
        assert_eq!(both.view(t).lens, two.view(t).lens);
    }
}

#[test]
fn a_dolly_zoom_keeps_what_it_looks_at_as_large() {
    let t = play("fov(20)\ndolly_zoom(80, 3)");
    let want = t.view(0.0).reach();
    for k in 0..=30 {
        let v = t.view(k as f64 / 10.0);
        assert!((v.reach() / want - 1.0).abs() < 1e-12);
    }
    assert!((t.view(3.0).lens - 40f64.to_radians().tan()).abs() < 1e-12);
    assert!(t.view(3.0).away < t.view(0.0).away / 3.0);
}

#[test]
fn turning_on_the_spot_leaves_the_eye() {
    let t = play("dolly(1, 0)\nturn(50, 1)\nturn(up=-20, seconds=1)");
    let eye = t.view(0.0).eye();
    for k in 0..=10 {
        assert!(close(t.view(k as f64 / 5.0).eye(), eye, 1e-9));
    }
    // To the right: what was ahead is now to the left.
    let v = t.view(1.0);
    let was = m::times(&v.orient, m::sub(t.view(0.0).target, eye));
    assert!(was[0] < 0.0);
}

#[test]
fn long_scenes_look_the_same_however_they_are_asked() {
    // Whatever is kept of moves long over changes nothing.
    let text = "for i in range(60):\n    with together():\n        orbit(7 * i, 0.3)\n        zoom(1.1 if i % 2 else 0.9, 0.2)\n    move(right=i % 5, seconds=0.1)";
    let t = play(text);
    let mut plain = t.clone();
    plain.forget_settled();
    for k in 0..240 {
        let at = k as f64 * 0.1;
        let (a, b) = (t.view(at), plain.view(at));
        assert!((0..3).all(|i| close(a.orient[i], b.orient[i], 1e-9)));
        assert!(close(a.target, b.target, 1e-9) && near(a.lens, b.lens));
    }
}

#[test]
fn the_view_starts_as_it_is_on_screen() {
    let mut set = crambin();
    set.now.rotate(0.4, 0.3);
    set.now.zoom = 1.7;
    set.now.pan = [12.0, -7.0];
    let t = play_in(&set, "hold(2)").unwrap().timeline;
    let c = t.at(1.0, (400, 300), 1).camera;
    let n = set.now;
    assert_eq!(c.orientation, n.orientation);
    assert_eq!((c.center, c.pan, c.radius), (n.center, n.pan, n.radius));
    assert!((c.zoom - n.zoom).abs() < 1e-6);
    assert!(!c.perspective && c.near == 0.0 && c.haze.is_none());
    // `reset` goes to the opening view whatever was there.
    let t = play_in(&set, "reset()").unwrap().timeline;
    let c = t.at(0.0, (400, 300), 1).camera;
    assert_eq!(c.orientation, set.home.orientation);
    assert_eq!((c.pan, c.center), (set.home.pan, set.home.center));
    // A lens is there from the start when any part of the scene needs one.
    let t = play("hold(1)\nfov(60, 1)");
    assert!(t.at(0.0, (400, 300), 1).camera.perspective);
    let t = play("perspective(False)\nhold(1)\nfov(60, 1)");
    assert!(!t.at(1.5, (400, 300), 1).camera.perspective);
}

// -- the structure ------------------------------------------------------------

#[test]
fn it_answers_about_the_structure() {
    let set = set_of(sample("4hhb.pdb.gz"));
    let says = |text: &str| play_in(&set, text).unwrap().printed.join("\n");
    assert_eq!(says("print(chains('protein'))"), "['A', 'B', 'C', 'D']");
    // 141 and 146 residues, as deposited.
    assert_eq!(
        says("print([count(f'protein and chain {c}', of='residues') for c in 'ABCD'])"),
        "[141, 146, 141, 146]"
    );
    assert_eq!(
        says("print(count('elem Fe'), len(residues('resn HEM')))"),
        "4 4"
    );
    assert_eq!(
        says("r = residues('resn HEM')[0]\nprint(r, count(r))"),
        "chain A and resi 142 and resn HEM 43"
    );
    // The irons of α1 and β2, from the file's coordinates.
    let s = &set.structure;
    let fe: Vec<[f64; 3]> = s
        .atoms
        .iter()
        .filter(|a| a.element.symbol() == "Fe")
        .map(|a| a.pos.map(f64::from))
        .collect();
    let want = m::length(m::sub(fe[0], fe[3]));
    let got: f64 = says("print(distance('chain A and elem Fe', 'chain D and elem Fe'))")
        .parse()
        .unwrap();
    assert!((got - want).abs() < 1e-9 && got > 20.0, "{got} {want}");
    // The mean of the atoms, as Focus takes it.
    let c: Vec<_> = s
        .atoms
        .iter()
        .filter(|a| s.chains[s.residues[a.residue as usize].chain as usize].id == "A")
        .map(|a| a.pos.map(f64::from))
        .collect();
    let mean = m::scale(
        c.iter().fold([0.0; 3], |t, p| m::add(t, *p)),
        1.0 / c.len() as f64,
    );
    let got = says("c = center('chain A')\nprint(c.x, c.y, c.z)");
    for (g, w) in got.split(' ').zip(mean) {
        assert!((g.parse::<f64>().unwrap() - w).abs() < 1e-9);
    }
}

#[test]
fn the_axes_of_a_rod_are_found() {
    let rod = |i: usize| {
        let t = i as f32 - 20.0;
        [t * 0.6, t * 0.8, if i % 2 == 0 { 0.5 } else { -0.5 }]
    };
    let one = Snapshot {
        step: None,
        pos: (0..40).map(rod).collect(),
        cell: None,
    };
    let s = Structure::beads("rod", 40, vec![one]);
    let p = play_in(
        &set_of(s),
        "a = axis()\nb = axis('all', 3)\nprint(dot(a, vec(0.6, 0.8, 0)), dot(a, b))",
    )
    .unwrap();
    let v: Vec<f64> = p.printed[0]
        .split(' ')
        .map(|x| x.parse().unwrap())
        .collect();
    assert!((v[0] - 1.0).abs() < 1e-3 && v[1].abs() < 1e-9, "{v:?}");
}

#[test]
fn a_focus_fills_the_picture_with_what_is_named() {
    let set = set_of(sample("4hhb.pdb.gz"));
    for text in [
        "focus('chain A and resn HEM', 1)",
        "fov(70)\nfocus('chain A and resn HEM', 1)",
        "focus('chain A and elem Fe', 1, fov=90)",
    ] {
        let t = play_in(&set, text).unwrap().timeline;
        let v = t.view(1.0);
        let c = t.at(1.0, (500, 500), 1).camera;
        // Everything named is on the picture, and none of it too near.
        let s = &set.structure;
        let sel = crate::select::Selection::parse("chain A and resn HEM and elem Fe").unwrap();
        let scale = 500.0 / (2.2 * c.radius) * c.zoom;
        for (a, taken) in s.atoms.iter().zip(sel.atoms(s)) {
            if !taken {
                continue;
            }
            let p = m::times(&v.orient, m::sub(a.pos.map(f64::from), v.target)).map(|x| x as f32);
            assert!(c.clears(p, 1.7), "{text}");
            let (p, _) = c.warp(p);
            assert!(
                p[0].abs() * scale < 250.0 && p[1].abs() * scale < 250.0,
                "{text}"
            );
        }
    }
}

#[test]
fn flying_goes_through_the_places_named_at_an_even_pace() {
    let t = play("fly([[0, 0, 60], [40, 0, 40], [60, 0, 0], [40, 10, -40]], 4, look=[0, 0, 0])");
    let eye = |s: f64| t.view(s).eye();
    assert!(close(eye(0.0), [0.0, 0.0, 60.0], 1e-6));
    assert!(close(eye(4.0), [40.0, 10.0, -40.0], 1e-6));
    let mut near = [f64::MAX; 2];
    let mut steps = Vec::new();
    for k in 0..400 {
        let p = eye(k as f64 * 0.01);
        for (n, q) in near.iter_mut().zip([[40.0, 0.0, 40.0], [60.0, 0.0, 0.0]]) {
            *n = n.min(m::length(m::sub(p, q)));
        }
        steps.push(m::length(m::sub(eye((k + 1) as f64 * 0.01), p)));
        // Always looking where it was told to.
        let v = t.view(k as f64 * 0.01);
        let to = m::unit(m::scale(v.eye(), -1.0)).unwrap();
        assert!(m::dot(to, m::scale(v.orient[2], -1.0)) > 0.999_99);
    }
    assert!(near.iter().all(|n| *n < 0.3), "{near:?}");
    let mean = steps.iter().sum::<f64>() / steps.len() as f64;
    assert!(steps.iter().all(|s| (s / mean - 1.0).abs() < 0.05));
}

#[test]
fn following_a_chain_keeps_beside_it_and_never_jumps() {
    let set = set_of(sample("4hhb.pdb.gz"));
    let t = play_in(&set, "follow('protein and chain B', 12)")
        .unwrap()
        .timeline;
    let s = &set.structure;
    let bones: Vec<[f64; 3]> = s
        .residues
        .iter()
        .filter(|r| s.chains[r.chain as usize].id == "B")
        .filter_map(|r| r.ca)
        .map(|i| s.atoms[i as usize].pos.map(f64::from))
        .collect();
    let mut last: Option<m::View> = None;
    for k in 0..=360 {
        let v = t.view(k as f64 / 30.0);
        let d = bones
            .iter()
            .map(|b| m::length(m::sub(*b, v.eye())))
            .fold(f64::MAX, f64::min);
        assert!((3.0..30.0).contains(&d), "{d} at frame {k}");
        if let Some(l) = last {
            assert!(m::dot(l.orient[2], v.orient[2]) > 0.97, "it jumps at {k}");
            assert!(m::length(m::sub(l.eye(), v.eye())) < 3.0);
        }
        last = Some(v);
    }
    let e = play_in(&set, "follow('protein')").unwrap_err();
    assert!(e.message.contains("one chain"), "{e}");
}

#[test]
fn a_trajectory_is_played_and_asked_of() {
    let frames = (0..5)
        .map(|k| Snapshot {
            step: None,
            pos: (0..4).map(|i| [i as f32, k as f32 * 10.0, 0.0]).collect(),
            cell: None,
        })
        .collect();
    let set = set_of(Structure::beads("moving", 4, frames));
    let p = play_in(
        &set,
        "print(frame_count(), center().y)\nframes(1, 5, 2)\nprint(center().y)\nframe(2)\nprint(center().y)\nhold(1)",
    )
    .unwrap();
    assert_eq!(p.printed, ["5 0.0", "40.0", "10.0"]);
    let at = |t: f64| p.timeline.at(t, (100, 100), 5).frame;
    assert_eq!(
        [at(0.0), at(0.5), at(1.0), at(1.99), at(2.5)],
        [0, 1, 2, 4, 1]
    );
}

#[test]
fn looks_and_captions_come_when_they_are_told() {
    let t = play("show('cartoon', 'color chain')\ncaption('one', seconds=2)\nhold(1)\nwith together():\n    orbit(9, 3)\n    with sequence():\n        hold(1)\n        show('style flat')\n        caption('two')\nshow('surface')");
    let at = |s: f64| t.at(s, (100, 100), 1).look;
    assert_eq!(
        [at(0.0), at(1.9), at(2.0), at(3.9), at(4.0)],
        [1, 1, 2, 2, 3]
    );
    assert_eq!(t.changes[0].commands, ["show cartoon", "color chain"]);
    assert_eq!((t.changes[1].line, t.changes[2].line), (8, 10));
    assert_eq!(
        [
            t.caption(0.0),
            t.caption(1.9),
            t.caption(2.0),
            t.caption(9.0)
        ],
        ["one", "one", "two", "two"]
    );
}

#[test]
fn shaking_leaves_nothing_behind_and_is_the_same_each_time() {
    let t = play("with together():\n    hold(1)\n    shake(2, 1)\nhold(1)");
    let pan = |s: f64| t.at(s, (1000, 1000), 1).camera.pan;
    assert_eq!(pan(0.0), [0.0; 2]);
    assert_eq!(pan(1.0), [0.0; 2]);
    let most = (0..100)
        .map(|k| pan(k as f64 / 100.0)[0].abs())
        .fold(0.0, f32::max);
    // Two hundredths of the picture, about.
    assert!((4.0..=20.0).contains(&most), "{most}");
    let again = play("with together():\n    hold(1)\n    shake(2, 1)\nhold(1)");
    assert_eq!(pan(0.33), again.at(0.33, (1000, 1000), 1).camera.pan);
}

#[test]
fn the_examples_run() {
    let hb = set_of(sample("4hhb.pdb.gz"));
    let small = crambin();
    for (name, text) in EXAMPLES {
        for set in [&hb, &small] {
            // The haemoglobin film is of haemoglobin.
            if name.contains("Haemo") && std::ptr::eq(set, &small) {
                continue;
            }
            let p = play_in(set, text).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(
                (2.0..60.0).contains(&p.timeline.length),
                "{name}: {}",
                p.timeline.length
            );
            for k in 0..200 {
                let t = p.timeline.length * k as f64 / 200.0;
                let c = p.timeline.at(t, (640, 360), 1).camera;
                assert!(
                    c.zoom.is_finite() && c.radius > 0.0 && c.center.iter().all(|x| x.is_finite())
                );
            }
        }
    }
}

/// The scene as a script plays it, drawn, against itself: the same script on
/// the same structure is the same picture.
#[test]
fn a_scene_is_the_same_picture_twice() {
    let set = crambin();
    let text = "fov(60)\nhaze(10, 60)\nwith together():\n    orbit(200, 2)\n    dolly(2, 2)\n    shake(1, 2)";
    let scene = crate::render::build_scene(
        &set.structure,
        Repr::Cartoon,
        Coloring::Chain,
        1.0,
        Style::Illustrative,
        Palette::Spectrum,
        false,
        false,
        &Appearance::default(),
    )
    .stamp();
    let draw = || {
        let t = play_in(&set, text).unwrap().timeline;
        let c = t.at(1.3, (320, 180), 1).camera;
        crate::render::render_cpu(&scene, &c, 320, 180, [1.0; 3], Style::Illustrative).bgra
    };
    assert_eq!(draw(), draw());
}

const REFERENCE: &str = include_str!("../../docs/scenes.md");

/// Every example in the reference and the README runs.
#[test]
fn the_examples_in_the_docs_run() {
    let set = set_of(sample("4hhb.pdb.gz"));
    let mut ran = 0;
    for text in [REFERENCE, include_str!("../../README.md")] {
        // Checked out on Windows, its lines end as they do there.
        let text = text.replace("\r\n", "\n");
        for part in text.split("```python\n").skip(1) {
            let (script, _) = part.split_once("```").unwrap();
            play_in(&set, script).unwrap_or_else(|f| panic!("{f}\n{script}"));
            ran += 1;
        }
    }
    assert_eq!(ran, 2);
}

/// And everything there is to call is in it.
#[test]
fn the_reference_names_everything() {
    let words: std::collections::HashSet<&str> = REFERENCE
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .collect();
    let all = stage::FUNCTIONS
        .iter()
        .chain(eval::BUILTINS)
        .chain(eval::BLOCKS);
    // Said once under one name.
    let same = ["wait", "length", "math"];
    let left: Vec<_> = all
        .filter(|n| !words.contains(**n) && !same.contains(n))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}
