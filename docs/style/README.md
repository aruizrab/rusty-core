# Style

One look for the README, the landing page, the web console and pictures of them. The values are in
[`tokens.css`](tokens.css). Use the tokens by name, so that a change here reaches everything.

![Rusty Core in raised letters on a steel plate that rusts from the left. The O of Core is a hexagonal nut with a glowing core.](banner.webp)

## The idea

The plate is steel, rust comes in from one side, and the core glows because it runs. Each of the
three has one job on a screen:

| Material | Means | Where |
|---|---|---|
| Steel | The machine: calm, exact, and out of the way | Surfaces, lines, text. More than nine tenths of a screen |
| Rust | The name | Banner, mark, links and the one main action. Never a state |
| Heat | Something runs or moves now | The core while it runs, packets on their way, the play button while it plays |

The nut has six sides, like the cells of a network. It is our mark: [`mark.svg`](mark.svg).

## Rules

- **Texture stays in pictures.** The banner and the scene of the landing page may look like real
  metal. Everything that people read or click is flat, with a cut edge (`--bevel`) at most. Texture
  behind text makes it hard to read.
- **Heat is rare.** If nothing runs, nothing glows. A saved run that is not playing is cold.
- **Rust is not a warning.** It is close to red and orange, so states have colors of their own, and
  always an icon and a word.
- **Color is never the only sign.** Interfaces have colors that stay apart for people with color
  blindness, but only just. Write `N2` on the line, or next to the mark.
- **Text uses `--ink`, `--ink-soft`, `--rust` or a state.** The colors of interfaces and `--heat` are
  for lines and shapes, not for text.
- **Motion shows what happens**, such as a packet that travels. No motion for decoration, and with
  `prefers-reduced-motion` packets appear at their place without traveling.
- **Light and dark count the same.** Follow the system, and check both.

The landing page [departs from some of them](#the-landing-page).

## Type

| | Font | Use |
|---|---|---|
| Names and titles | Archivo, weight 750, width 112 | Few words. Sentence case |
| Text and controls | Archivo, weight 400 to 600, width 100 | 16 px for text, at least 13 px anywhere |
| Titles of the landing page | Archivo, weight 850, width 68 | Large, at most a few words |
| Data | JetBrains Mono | Bytes, times, addresses, identifiers, commands. Digits line up |

Both are free under the SIL Open Font License. A page serves the font files itself, so that the console works
without internet and visitors are not reported to a font service.

## Shapes

- Corners are 4 px. Round shapes are for the core and for phones only.
- Core functions are hexagons, gNBs are squares standing on a corner, phones are circles. The shape
  tells them apart without color.
- Things that can be clicked are at least 44 px high on a touch screen, and have a visible focus ring in `--rust`.

## The landing page

It is the one place that shows off. Where it differs from the rules above, this counts:

- **It is always dark**, because the core is what lights the metal. The other tokens are the dark ones.
- **The scene is a picture that moves**: textured metal in 3D, with a glow, embers and a camera that drifts. The name
  and the network are in it. Text that people read or click stands on plates in front of it. Only the first
  lines and the title of the network stand on the scene, in white and with a dark shadow.
- **The core is the lamp**, so it glows from when there is a run to show, also if that is a recording or stands still.
  The functions glow a little with it, and brightly when a message concerns them. A line that is up is warm, and hot
  where a message is.
- **gNBs are masts and phones are slabs**, as people know them. Core functions stay hexagons.
- **Three bands have a color of their own**: bright steel, dark steel and rust. Rust is a surface only there.
- **With `prefers-reduced-motion`** nothing drifts or shakes, no sparks fly, messages are at their end at once, and
  the name changes to the network without a way between them.
- **A function that takes no part is almost cold**, and its label says so in words.

## Contrast

Checked against `--ground`, `--plate` and `--raised` in light and dark: text colors have at
least 4.5:1, and `--edge`, `--heat` and the colors of interfaces at least 3:1, as WCAG 2.2 AA asks.
`--line` has less, so it only separates what is clear without it. The border of a field or
button is `--edge`.

## Files

| File | For |
|---|---|
| `tokens.css` | Colors, fonts and edges |
| `mark.svg` | The mark, also as the icon of a page |
| `banner.webp` | The top of the README |
| `social-preview.jpg` | The picture that GitHub shows where someone shares a link. Only the maintainer can upload it, in the settings of the repository |
| `head-wide.webp`, `head-narrow.webp` | The top of the landing page without WebGL, for wide windows and phones |
| `fonts/` | Archivo and JetBrains Mono with the Latin letters only, and their licenses. `archivo-black.woff2` is Archivo at weight 850 and width 68 |
| `render.py` | Makes the four pictures. Its first lines say how |
