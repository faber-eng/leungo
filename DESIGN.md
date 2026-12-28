# Design: the Leungo dashboard

Audience: people listening on headphones, not audio engineers. Direction: a
reference supplied by the owner (dark, light large type, a sphere as the
centrepiece), applied to the features Leungo has.

Dials (antislop): ENERGY 2, RHYTHM 2, MOTION 2. Web: variance 6, motion 4,
density 5.

## Signature: the listening sphere
The live spectrum as rays, and around it the EQ curve with one dot per band,
pushed out for a boost and pulled in for a cut. Real values only. The album
cover sits in the middle, like the label on a record.

## Backdrop
The same cover fills the window behind everything, blurred, darkened and faded,
so each song colours the page and the text stays readable on a white cover.

## Glass
Asked for by the owner. Only two surfaces have it, so it marks what floats: the
settings panel and the graph dock. Two still lights sit behind them, because
glass with nothing behind it is just grey. Reduced transparency makes both solid.

## Palette
| Role | Hex | Why |
|---|---|---|
| Background | `#0d0d0e` | neutral near-black, so the cover and the accent bring the colour |
| Text / secondary / hint | `#f3f1fa` / `#c2c1c6` / `#a9a8ad` | AA on the brightest part of the glass |
| Accent | `#e39a2c` (default) | the logo's saffron: artist, selection, the EQ, the main switch |
| Error | `#f0958a` | state only |

The theme button at the top right offers violet, sky, mint and rose as well. The
list is fixed so that each accent stays readable. The glass
and the two lights take the accent; the background and greys are neutral. The
logo in the page is the one-colour version.

## Type
The system face, so the page stays offline. Weight 300 and large for the track
title, the thing on screen that changes; 400 and 500 elsewhere.

## Layout
One screen, no page scroll from 900 by 600 px up: what plays, what Leungo does,
how to shape it. Settings are in three tabs (Sound, Headphones, Output) so only
one job shows at a time. The dock opens on the lyrics, with the graph as its
second view. Advanced adds sliders. Controls are
filled, not outlined; only fields have borders. One column under 620 px.

## Motion
Only data moves, at most 30 frames a second. Reduced motion skips the easing,
and "Pause visuals" holds everything still.

## Not included
No transport, track mixer or spatial controls: Leungo does not have them.
