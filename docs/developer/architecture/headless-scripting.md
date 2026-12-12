# Headless scripting (`ferrocadcmd`)

`ferrocadcmd` runs a Python script against FerroCAD's native modules with no window
and no GPU. It is the `freecadcmd` equivalent, and it is what the
[cads-last-stand](https://github.com/theironchef/cads-last-stand) conformance adapter
drives (`adapters/ferrocad.py --cmd PATH/ferrocadcmd`).

## Use

```
sh tools/occt-prepare.sh     # fetch the OCCT prefix into .occt/prefix (once)
./build.sh                   # build python/*.abi3.so
./ferrocadcmd script.py
```

`ferrocadcmd` sets `PYTHONPATH=$PWD/python` and `LD_LIBRARY_PATH=$PWD/.occt/prefix/lib`
and then execs `python3`. It does not guess: a missing prefix or extension is an error
that names the command to run.

`FreeCAD`, `Part`, `Mesh` and `MeshPart` are importable, on the FreeCAD-compatible
surface (`Part.makeBox`, `Shape.makeFillet`, `PartDesign::Draft`, `Part::ImportStep`,
`Part.read` (BREP), ...). The extensions are `abi3`, so a CPython newer than PyO3's
declared maximum works with `PYO3_USE_ABI3_FORWARD_COMPATIBILITY=1`, which
`ferrocadcmd` exports.

## The conformance corpus

`adapters/ferrocad.py` (in the corpus repository) runs one `ferrocadcmd` process per
item and writes `results/ferrocad-<version>.jsonl`. See that repository's
`adapters/README.md` for the contract. The first baseline on corpus 0.5.0 (Linux,
FerroCAD 0.1.7) was measured with:

```
python3 adapters/ferrocad.py --cmd PATH/ferrocadcmd --jobs 8 --timeout 60
python3 -m cadexact.judge results/ferrocad-0.1.7.jsonl
```

The adapter reports `offset_face`, `move_face` and `vertex_chamfer` as `unsupported`
(the same gaps the FreeCAD adapter has), and composes the rest as that adapter does.
