# Icon sources

Icons in `data/icons/hicolor` are generated from this directory by `scripts/icons/build-icons.py`; never edit the hicolor output by hand. Run it after changing a source and commit the generated icons; `--check` fails when they are stale.

## Application icon

`com.rtosta.DriveSync.svg` is the single master on the 128 px [GNOME app icon grid](https://gitlab.gnome.org/Teams/Design/HIG-app-icons/-/blob/master/template.svg); preview it with GNOME App Icon Preview. Its hidden `devel` group holds the development stripes: the production icon omits it and the Devel icon shows it. Both profiles share `com.rtosta.DriveSync-symbolic.svg`, which follows the symbolic rules below.

## MIME type icons

MIME type icons are generated from `mimetypes/`. `icon-tokens.json` owns the shared geometry, tones, category palette and the icon-to-category map. Each category provides a full-color pictogram on the 64 px grid and a symbolic pictogram on the 16 px grid; the remote cloud and native-reference arrow badges are sources too.

- Full-color pictograms stay inside the glyph area, use white 2.5 px round strokes or small fills, and mark secondary elements with 72% opacity.
- Symbolic pictograms use only filled `path`, `rect` and `circle` elements without styling, so GTK can recolor them; use `fill-rule="evenodd"` for holes.
- The template cuts the badge gap with a clip path and enforces at least 3:1 contrast between white pictograms and the lightest page tone.
