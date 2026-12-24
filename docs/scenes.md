# Scene scripts

A scene is a script that says what the camera does and what is shown, moment by
moment. It plays in the view and is filmed from the same text, frame for frame
alike. Files end in `.scene`.

```python
reset()                                  # the whole structure, from the front
show("cartoon", "color chain", "spheres ligand")

with together():                         # these two at the same time
    orbit(180, seconds=6)
    zoom(1.4, seconds=6)

for ligand in residues("ligand")[:3]:    # then one after another
    caption(ligand)
    focus(ligand, seconds=2, margin=6)
    hold(1)
```

## The language

A small part of Python, with nothing to install: numbers, text and f-strings,
lists, tuples and dictionaries, slices, `if`/`elif`/`else`, `for`, `while`,
`break`, `continue`, `def` with defaults and arguments by name, `return`,
comprehensions, `x if a else b`, comments. There is no `import`, no `class`, and
no way to files, the network or other programs.

- Built in: `abs all any bool choice clamp dict enumerate float int len list max min print
  randint range reversed round seed sorted str sum tuple uniform zip`, and
  `sin cos tan asin acos atan atan2 degrees radians sqrt pow exp log log2 log10 hypot
  floor ceil pi tau`.
- Places and directions: `vec(x, y, z)` with `+ - * /`, `.x .y .z`, and
  `dot cross length unit lerp(a, b, part)`.
- `print()` writes below the script.
- Chance (`uniform`, `randint`, `choice`) comes out the same each time. `seed(n)`
  gives another run of it.
- A script may take 20 seconds and 256 MB, and a scene lasts an hour at most. An
  endless `while` is stopped, with its line.

## Time

Each move takes `seconds`, and the next starts when it ends. With `seconds=0` it is
a cut.

- `ease=` is `"linear"`, `"in"`, `"out"` or `"in-out"`.
- `with together():` starts everything in it at once, and ends with the longest.
- `with sequence():` inside it has its moves one after another.
- `hold(seconds=1)` waits. `now()` is the time so far.

## The camera

Distances are in ångström and angles in degrees. Wherever a place is asked for, a
selection such as `"chain A and resi 87"` will do, and means its middle. Selections
are written as in the console.

| | |
| --- | --- |
| `reset(seconds=0)` | the whole structure, from the front |
| `orbit(degrees=360, seconds=6, axis="y")` | round what it looks at; `axis` is `"x"`, `"y"`, `"z"` of the screen, or a direction in the structure |
| `tilt(degrees, seconds=6)`, `roll(degrees, seconds=6)` | the same, over the top, and about the line of sight |
| `turn(right, up, seconds=2)` | turns the camera on the spot |
| `move(right, up, forward, seconds=2, by=None)` | moves it, or with `by` along a direction in the structure |
| `zoom(factor, seconds=2)` | a longer lens: 2 is twice as large |
| `dolly(factor, seconds=2, to=None)` | nearer with the same lens; `to` is a distance |
| `fov(degrees, seconds=0)` | how wide the lens is, 1 to 150 |
| `focus(what, seconds=1, margin=2, fov=None)` | fills the picture with a selection |
| `look(eye, at, seconds=0, up=None, fov=None)` | from one place to another |
| `face(what, seconds=2, up=None)` | brings a direction, or the side a selection is on, to the front |

Made ready:

| | |
| --- | --- |
| `fly(points, seconds=6, look=None, up=None)` | a smooth line through places, looking ahead, or at `look` |
| `follow(chain, seconds=10, above=13, behind=10, smooth=17)` | rides along one chain's backbone |
| `crash_zoom(what, seconds=0.6, fov=50, margin=2, shake=1.5)` | rushes at it, and jolts |
| `dolly_zoom(degrees, seconds=4)` | changes the lens and backs off, so what it looks at keeps its size |
| `shake(strength=1, seconds=0.6, hit=False)` | an unsteady hand, or with `hit` a knock that dies away |

Among the atoms, what comes nearer than 2.5 Å to the camera is left out whole.
`clip(distance)` changes that. `perspective(False)` flattens the view.

## What is shown

| | |
| --- | --- |
| `show("cartoon", "color chain", …)` | console commands about looks, at that moment: `cartoon tube licorice surface sticks spheres`, `color`, `palette`, `style`, `sticks`/`spheres`/`hide` with a selection, `clear`, `label`, `distance`, `angle`, `dihedral`, `iso`, `carbons`, `water`, `hydrogens` |
| `caption(text, seconds=None)` | writing along the foot; `caption()` takes it away |
| `haze(start, end, strength=0.85, seconds=0)` | fades what is further off than `start`, as far as `end`; `haze(None)` ends it |
| `frame(n)`, `frames(first, last, seconds)` | a trajectory's frame, or its frames played |

## Asking

`center(selection)`, `radius(selection)`, `distance(a, b)`,
`count(selection, of="atoms")` (or `"residues"`, `"chains"`), `chains(selection)` and
`residues(selection)` as lists to go through, `points(selection)` for each atom's
place, `axis(selection, which=1)` for its longest way across, `eye()`, `target()`,
`frame_count()`.

## For films

- `motion_blur(shutter=0.5, samples=8)` averages that many pictures over that part of
  each frame. It costs as many times the work, and is seen in the film only.
- `fps(rate)` sets the frame rate, unless the film is told another.
