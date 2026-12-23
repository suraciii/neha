# Managed by Neha for the isolated office runtime (the desktop app and `neha computer prepare-office` share this file).
#
# This file is imported automatically when this virtual environment starts.
# It imports nothing heavy: a tiny import hook applies the chart defaults only
# when a script imports matplotlib, so other commands pay no startup cost.
# Every step is wrapped so a broken configuration never blocks Python.
import os

_ENV_BACKEND = os.environ.get("MPLBACKEND")
if not _ENV_BACKEND:
    os.environ["MPLBACKEND"] = "Agg"

_CJK_FONTS = (
    "Microsoft YaHei",
    "PingFang SC",
    "Hiragino Sans GB",
    "WenQuanYi Zen Hei",
    "Noto Sans CJK SC",
    "SimHei",
    "DejaVu Sans",
)


def _configure_matplotlib(matplotlib):
    try:
        if not _ENV_BACKEND:
            matplotlib.use("Agg", force=False)
        rc = matplotlib.rcParams
        if not _ENV_BACKEND:
            rc["backend"] = "Agg"
        rc["font.family"] = "sans-serif"
        rc["font.sans-serif"] = list(_CJK_FONTS)
        rc["axes.unicode_minus"] = False
    except Exception:
        pass


class _ConfiguredMatplotlibLoader:
    def __init__(self, loader):
        self._loader = loader

    def create_module(self, spec):
        create = getattr(self._loader, "create_module", None)
        return create(spec) if create is not None else None

    def exec_module(self, module):
        self._loader.exec_module(module)
        try:
            _configure_matplotlib(module)
        except Exception:
            pass

    def __getattr__(self, name):
        return getattr(self._loader, name)


class _MatplotlibFinder:
    def find_spec(self, fullname, path=None, target=None):
        if fullname != "matplotlib":
            return None
        try:
            import sys

            for finder in tuple(sys.meta_path):
                if finder is self:
                    continue
                find = getattr(finder, "find_spec", None)
                if find is None:
                    continue
                spec = find(fullname, path, target)
                if spec is not None:
                    break
            else:
                return None
            loader = spec.loader
            if (
                loader is not None
                and hasattr(loader, "exec_module")
                and not isinstance(loader, _ConfiguredMatplotlibLoader)
            ):
                spec.loader = _ConfiguredMatplotlibLoader(loader)
            return spec
        except Exception:
            return None


def _install():
    import sys

    if "matplotlib" in sys.modules:
        _configure_matplotlib(sys.modules["matplotlib"])
        return
    if not any(isinstance(finder, _MatplotlibFinder) for finder in sys.meta_path):
        sys.meta_path.insert(0, _MatplotlibFinder())


try:
    _install()
except Exception:
    pass
