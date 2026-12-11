"""Rasterize the original dualsense-tester design button layers as D2D masks."""
import argparse
import copy
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import struct
import subprocess
import tempfile
import xml.etree.ElementTree as ET

from PIL import Image

SVG = "http://www.w3.org/2000/svg"
ET.register_namespace("", SVG)
LAYERS = {
    "dualsense": (
        "triangle", "circle", "cross", "rect", "dpad-up", "dpad-left",
        "dpad-down", "dpad-right", "create", "options", "l1", "r1", "l2",
        "r2", "mute", "touchpad", "ps",
    ),
    "dualsenseEdge": (
        "Active_Triangle", "Active_Circle", "Active_Cross", "Active_Square",
        "ActiveDPad", "ActiveDPad2", "ActiveDPad1", "ActiveDPad3",
        "Active_Create", "Active_Option", "Active_L1", "Active_L2",
        "Active_LT", "Active_RT", "Active_Mute", "Touchpad", "Active_LFn",
        "Active_RFn", "Active_LBack", "Active_RBack", "PS",
    ),
}


def rasterize(root, node, directory, fill_outlines):
    name = node.get("id")
    layer = ET.Element(root.tag, root.attrib)
    _, _, width, height = root.get("viewBox").split()
    layer.set("width", width)
    layer.set("height", height)
    shape = copy.deepcopy(node)
    if fill_outlines:
        for part in shape.iter():
            style = part.get("style", "")
            if "fill:none;" in style:
                part.set("style", style.replace("fill:none;", "fill:#000;") + ";stroke:none")
    layer.append(shape)
    svg = directory / f"{name}.svg"
    png = svg.with_suffix(".png")
    ET.ElementTree(layer).write(svg, encoding="utf-8")
    subprocess.run(
        ["magick", "-background", "none", str(svg), "-resize", "720x", str(png)],
        check=True,
    )
    with Image.open(png) as image:
        alpha = image.convert("RGBA").getchannel("A")
        box = alpha.getbbox()
        if box is None:
            raise ValueError(f"Empty button layer: {name}")
        left, top, right, bottom = box
        return struct.pack("<HHHH", left, top, right - left, bottom - top) + alpha.crop(box).tobytes()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("design", type=Path, help="Original dualsense-tester design directory")
    parser.add_argument("output", type=Path, help="OpenDS assets/controllers directory")
    args = parser.parse_args()
    for model, layers in LAYERS.items():
        root = ET.parse(args.design / f"{model}.svg").getroot()
        by_id = {item.get("id"): item for item in root.iter()}
        with tempfile.TemporaryDirectory() as temp, ThreadPoolExecutor(max_workers=4) as pool:
            directory = Path(temp)
            masks = pool.map(
                lambda name: rasterize(root, by_id[name], directory, model == "dualsense"), layers
            )
            (args.output / f"{model}.buttons").write_bytes(b"".join(masks))


if __name__ == "__main__":
    main()
