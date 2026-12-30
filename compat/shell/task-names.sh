#!/bin/sh
# SPDX-License-Identifier: MIT
echo TASK_BEGIN
/test/init
echo name=$?
/test/execat-groups
echo exec=$?
echo TASK_END
exec /bin/busybox poweroff -f
