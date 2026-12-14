#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int min3(int a, int b, int c) {
  int m = a;
  if (b < m) m = b;
  if (c < m) m = c;
  return m;
}

static int levenshtein_distance(const char* s1, const char* s2) {
  int mt = (int)strlen(s1);
  int nt = (int)strlen(s2);
  const char* str1 = mt <= nt ? s1 : s2;
  const char* str2 = mt <= nt ? s2 : s1;
  int m = str1 == s1 ? mt : nt;
  int n = str1 == s1 ? nt : mt;

  int prev[m + 1];
  int curr[m + 1];
  for (int i = 0; i <= m; i++) prev[i] = i;

  for (int i = 1; i <= n; i++) {
    curr[0] = i;
    for (int j = 1; j <= m; j++) {
      int cost = (str1[j - 1] == str2[i - 1]) ? 0 : 1;
      curr[j] = min3(prev[j] + 1, curr[j - 1] + 1, prev[j - 1] + cost);
    }
    for (int j = 0; j <= m; j++) prev[j] = curr[j];
  }
  return prev[m];
}

int main(int argc, char** argv) {
  if (argc < 3) return 1;
  int passes = atoi(argv[1]);
  FILE* f = fopen(argv[2], "r");
  if (!f) return 1;
  fseek(f, 0, SEEK_END);
  long sz = ftell(f);
  fseek(f, 0, SEEK_SET);
  char* buf = malloc((size_t)sz + 1);
  size_t got = fread(buf, 1, (size_t)sz, f);
  buf[got] = '\0';
  fclose(f);

  int cap = 128, nwords = 0;
  char** words = malloc((size_t)cap * sizeof(char*));
  char* tok = strtok(buf, "\r\n");
  while (tok) {
    if (nwords == cap) {
      cap *= 2;
      words = realloc(words, (size_t)cap * sizeof(char*));
    }
    words[nwords++] = tok;
    tok = strtok(NULL, "\r\n");
  }

  int pairs = nwords * (nwords - 1) / 2;
  long last_sum = 0;
  for (int p = 0; p < passes; p++) {
    long* ds = malloc((size_t)pairs * sizeof(long));
    int k = 0;
    for (int i = 0; i < nwords; i++) {
      for (int j = i + 1; j < nwords; j++) {
        ds[k++] = levenshtein_distance(words[i], words[j]);
      }
    }
    long sum = 0;
    for (int i = 0; i < pairs; i++) sum += ds[i];
    last_sum = sum;
    free(ds);
  }
  printf("%ld\n", last_sum);
  free(words);
  free(buf);
  return 0;
}
