# Icon sources

Maintain the editable master `drivesync.svg` using GNOME App Icon Preview and the [GNOME icon template](https://gitlab.gnome.org/Teams/Design/HIG-app-icons/-/blob/master/template.svg). Export production and development icons to the corresponding hicolor application-ID paths. Keep symbolic icons monochrome and suitable for small sizes. Maintain one master rather than independent channel designs.

## MIME type icons

MIME type icons are generated from `mimetypes/`; never edit the hicolor output by hand. `tokens.json` owns the shared geometry, tones, category palette and the icon-to-category map. Each category provides a full-color pictogram on the 64 px grid and a symbolic pictogram on the 16 px grid; the remote cloud and native-reference arrow badges are sources too.

- Full-color pictograms stay inside the glyph area, use white 2.5 px round strokes or small fills, and mark secondary elements with 72% opacity.
- Symbolic pictograms use only filled `path`, `rect` and `circle` elements without styling, so GTK can recolor them; use `fill-rule="evenodd"` for holes.
- The template cuts the badge gap with a clip path and enforces at least 3:1 contrast between white pictograms and the lightest page tone.

Run `scripts/icons/build-mimetype-icons.py` after changing a source and commit the generated icons; `--check` fails when they are stale.
