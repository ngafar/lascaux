# Lascaux project format, version 1

A `.lascaux` file is a ZIP archive of one document. Save writes this file. Export PNG writes a flattened image instead.

The archive stores each layer's pixels and the layer list. It does not store undo history or the viewport.

## Archive entries

The archive contains `manifest.json` and one PNG per layer. It contains nothing else.

| Entry | Contents |
| --- | --- |
| `manifest.json` | UTF-8 JSON, described below |
| `layers/<id>.png` | Lossless 8-bit RGBA pixels for that layer |

Entry names use `/`. A name that is absolute, empty, `.`, or `..` is rejected. Compression is store or deflate. The decoder reads the archive in memory and does not write the entries to a filesystem.

## manifest.json

`layers` is ordered from bottom to top.

```json
{
  "format_version": 1,
  "width": 2,
  "height": 1,
  "pixel_format": "rgba8",
  "next_layer_id": 4,
  "layers": [
    {
      "id": 1,
      "name": "Under",
      "visible": false,
      "opacity": 1.0,
      "file": "layers/1.png"
    }
  ]
}
```

`format_version` is the integer 1. Any other version is unsupported. `pixel_format` is the string `rgba8`. `width` and `height` are the canvas size in pixels. `next_layer_id` is an integer greater than every layer `id`. A deleted layer's id stays below that mark, so opening the file and adding a layer does not reuse it.

Each layer object has:

- `id`, a JSON integer, unique in the file
- `name`, 1 to 1024 Unicode scalar values
- `visible`, a boolean
- `opacity`, a number from 0 through 1
- `file`, the string `layers/<id>.png`, with `<id>` in decimal and no leading zeros

Unknown fields are rejected.

## Layer PNG

Each layer file is an 8-bit RGBA PNG. Its width and height match the manifest. The samples are that layer's pixels, including color stored under a fully transparent pixel. The file is not a composite of the stack. A PNG in another color type is rejected.

## Limits

A file outside these limits is rejected. Saving uses the same limits and refuses to write a file this version cannot open. The document that is already open stays as it was.

| Limit | Maximum |
| --- | --- |
| Archive size | 512 MiB |
| One entry, uncompressed | 512 MiB |
| All entries, uncompressed | 1 GiB |
| `manifest.json` | 1 MiB |
| Layers | 128 |
| Canvas | 64,000,000 pixels, and both sides are non-zero |
| Pixels in all layers together | 256,000,000 |

The canvas limit is the same one `Document::new` uses.
