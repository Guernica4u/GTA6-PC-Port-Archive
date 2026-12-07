"""Package entrypoint (`python3 -m victory_launcher`)."""

import sys

from victory_launcher.application import main

if __name__ == "__main__":
    sys.exit(main())
