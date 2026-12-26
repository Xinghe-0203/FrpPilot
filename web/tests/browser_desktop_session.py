"""CI entry point for the current private desktop bridge and session contract.

The desktop has automatic native session recovery and no user-facing lock or
password UI. Browser administration still requires its independent login.
"""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from browser_desktop import main


if __name__ == "__main__":
    main()
