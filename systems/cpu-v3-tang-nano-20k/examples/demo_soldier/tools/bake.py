"""Keep the diffuse material independent of pose and lighting."""

from PIL import Image


def material(actor):
    return actor.texture.resize((512, 512), Image.Resampling.LANCZOS)
