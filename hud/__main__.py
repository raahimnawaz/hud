from __future__ import annotations

import sys


def main() -> None:
    # Portable mode has to be switched on before the rest of hud is imported:
    # config paths are resolved at import time.
    from hud.core import portable

    root = portable.find_root()
    if root is not None:
        from hud.core.manifest import verify_bundle

        problem = verify_bundle(root)
        if problem:
            print(f"hud: refusing to start from {root}: {problem}", file=sys.stderr)
            sys.exit(2)
        portable.activate(root)

    from hud.app import HudApp
    from hud.core.config import Config

    HudApp(Config.load()).run()


if __name__ == "__main__":
    main()
