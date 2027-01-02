"""PROBE 2940: reads the window of a program through UI Automation without a stop, as the driver does before each key."""

import sys
import time

from agterm_conformance.drivers.uia import UiaDriver

driver, end, reads = UiaDriver(int(sys.argv[1])), time.monotonic() + float(sys.argv[2]), 0
while time.monotonic() < end:
    try:
        driver._key_window()
        if reads % 20 == 0:
            driver._all_elements()
        reads += 1
    except Exception as error:  # the window goes at the end
        print(type(error).__name__, str(error)[:200])
        time.sleep(0.5)
    time.sleep(0.002)
print("reads", reads)
