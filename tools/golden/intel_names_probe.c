/* What btop v1.4.8 calls each of Intel's 65,536 device ids, as tests/golden/intel_names.tsv: "FIRST LAST NAME", without
 * those that it does not know. Linked by linux.sh against btop's unmodified src/linux/intel_gpu_top.
 * (rtop, Apache-2.0; original, not ported) */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

char *get_intel_device_name(const char *device_id);

int main(void) {
  char *last = NULL, id[8];
  unsigned first = 0;
  for (unsigned n = 0; n <= 0x10000; n++) {
    snprintf(id, sizeof id, "0x%04x", n & 0xffff);
    char *name = n <= 0xffff ? get_intel_device_name(id) : NULL;
    if (last && (!name || strcmp(name, last))) printf("%04x\t%04x\t%s\n", first, n - 1, last);
    if (!last || !name || strcmp(name, last)) first = n;
    free(last);
    last = name;
  }
}
