# The Mellifer site

"The hive at night": one page, one WebGL honeycomb, awake as far as you scroll.
Built with Astro, plain CSS and no other libraries.

    npm install
    npm run dev                                 # http://localhost:4321
    SITE=https://your.domain npm run build      # writes dist/, plain files for any host

`SITE` sets the canonical address and the share picture's address.

## Where things are

- `src/site.js`: the repository address and the download button.
- `src/pages/index.astro`: the words and the eight scenes.
- `src/scripts/main.js`: the director. What happens at which point of the scroll.
- `src/scripts/hive.js`: draws the comb, the honey and the bees.
- `src/pages/speed.astro`: `/speed/`, made from `src/speed.md`.

Reduced motion, data saving, no WebGL and no JavaScript all get a page of stills.

## Colours mean something

The page is black and white; only the bees are yellow. Light: an agent is working. Dim: idle. Pictures of the app are shown without colour.
Neither is decoration.

## Before it goes live

- `src/pages/docs/` was written from the CLI's own help, `crates/core/src/connect.rs` and `docs/BOXES.md`.
  Check it when a command or a label changes.
- **Push the code first.** Checked 2026-12-26: GitHub's `main` was still the Mac version of 20 December,
  without the Windows app, chats and boxes this site describes.
- `src/pages/works.astro` and `safety.astro` follow `docs/STATUS.md`. Change them together, with the date.
- When another agent gets chats, change the hero, `how.astro`, `works.astro` and `start.astro`.
- When there is an installer, set `DOWNLOAD` in `src/site.js`.
- Film the lid test with the real `claude` and change the note in the lid scene.
- When a goal ends in a real pull request on GitHub, change the note in the swarm scene.
- When the review screens are done, replace the drawing in the review scene.
- After measuring again, copy `docs/SPEED.md` over `src/speed.md` (aims first) and
  change the numbers in the numbers scene.
- The app pictures are the real app with sample chats. Take them again when it changes.
- Try it on a real iPhone, Safari, Firefox and a slow laptop.
