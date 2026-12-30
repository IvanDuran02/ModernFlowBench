"""Print the labels of the file systems at these mount points.

A worker can ask the same question about every file that it can open, and
nothing in its sandbox can prevent that. Other ways to a label, such as udev,
could also show names that no worker sees.
"""
import errno
import fcntl
import json
import os
import re
import sys

FS_IOC_GETFSLABEL = 0x81009431
UNSUPPORTED = {errno.ENOTTY, errno.EOPNOTSUPP, errno.EINVAL, errno.ENOSYS}

labels = []
for place in sys.argv[1:]:
    # The kernel writes a space in a mount point as `\040`.
    path = re.sub(rb"\\([0-7]{3})", lambda code: bytes([int(code[1], 8)]), os.fsencode(place))
    label = bytearray(256)
    file = os.open(path, os.O_RDONLY | os.O_CLOEXEC)
    try:
        fcntl.ioctl(file, FS_IOC_GETFSLABEL, label)
    except OSError as error:
        # Then a worker does not get an answer either.
        if error.errno not in UNSUPPORTED:
            raise
    finally:
        os.close(file)
    labels.append(label.split(b"\0")[0].decode("utf-8", "backslashreplace"))
print(json.dumps(labels))
