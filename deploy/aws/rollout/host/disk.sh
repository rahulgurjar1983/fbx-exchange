set -euo pipefail
echo "DISK_AVAIL_KB $(df -Pk / | awk 'NR == 2 {print $4}')"
echo DONE
