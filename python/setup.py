"""Wheels with libquire inside (D157). The package is pure Python over a
shared library loaded with ctypes, so a wheel fits any Python 3 on its
platform: tagged ``py3-none-<platform>``. ``QUIRE_WHEEL_PLAT`` sets the
platform tag (``scripts/build-wheel.sh`` works it out); otherwise the
build machine's is used."""

import os

from setuptools import setup
from setuptools.dist import Distribution

try:
    from setuptools.command.bdist_wheel import bdist_wheel
except ImportError:  # setuptools < 70.1
    from wheel.bdist_wheel import bdist_wheel


class BinaryDistribution(Distribution):
    def has_ext_modules(self):
        return True


class PlatformWheel(bdist_wheel):
    def finalize_options(self):
        super().finalize_options()
        self.root_is_pure = False

    def get_tag(self):
        _, _, plat = super().get_tag()
        return "py3", "none", os.environ.get("QUIRE_WHEEL_PLAT") or plat


setup(distclass=BinaryDistribution, cmdclass={"bdist_wheel": PlatformWheel})
