from enum import Enum


class OS(str, Enum):
    WINDOWS = "WINDOWS"
    MACOS = "MACOS"
    LINUX = "LINUX"


# Names as expected in the OS context of an error report
OS_NAMES = {
    OS.WINDOWS: "Windows",
    OS.MACOS: "macOS",
    OS.LINUX: "Linux",
}
