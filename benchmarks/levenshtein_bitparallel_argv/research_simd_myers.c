/*
 * Exact SIMD / Carry-Lookahead Myers Levenshtein Research Prototype
 *
 * Compares PR #33 exact dynamic-band scalar Myers against AVX2 formulations:
 *   - lev_pr33:                 PR #33 scalar baseline
 *   - lev_avx2_tb8:             Dual-band 8-block interleaved tiled anti-diagonal
 *                               wavefront AVX2 Myers (2.01x-2.41x compute speedup)
 *
 * Build & run (oracle verification + multi-regime compute benchmark):
 *   gcc -O3 -march=native -Wall -Wextra \
 *       benchmarks/levenshtein_bitparallel_argv/research_simd_myers.c \
 *       -o /tmp/research_simd_myers && /tmp/research_simd_myers
 *
 * Single-shot end-to-end mode (exit code = dist & 127):
 *   /tmp/research_simd_myers --e2e 4096
 */
#if !defined(__AVX2__)
#error "Compile with -march=native or -mavx2"
#endif

#include <immintrin.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static const char A[] = "ktyhgpipmzypgbwzuhihcxoladytkpobslofapudaninqfkvctyhedipkzchsjgnopylojinyhezmrwtsjmdabqdepmfujexebyjkxidyxwfknulsxahapydmhezktengturwzsdwpcngxylidipedwlwzarwtwtulgbwjkvabmzwfafkxgbktefcrapmvujcbcbkvqlkbqpybqbmjqvozexmnqnknavqhwtulqtgvcladufatspcjqpcpkletgrehgnodixexwjabcpihcxgpmrspsdqfgzuhapwpgpwbkdadoratytwrevevalwhwfwnubqfilkjqluhyzipgjetmfsjgzgvanctsvoncfcrktyzgpmdchkzipuxihonozmpizgjqlmpktqpkhwxotaritglovovonatszqtinqxotatgtqhuhglobejyvwlwzijixersxstyzydsjqnyvcxynsxopmhobarqbmpatclgxgzcxmfglezchorynofuvmtefgvqdsbmlezinuzufetczqhyhcpmhufenuzglghspcvkpmrabcdwncpahmlupqropmrcjktahunsjuzypirqhipkbgpunwzmladwxmjgnixczkhgpktelgjmnmnuvuvujizyrmzsbaludarwngbovslkngxwnopwjytapqxehihgfuxkdchejydunazivkjmharqfcbizkfkvezitghuzsbaxspkrypghydqxahwncnsrqfwnqnyfsxmhidgfoxetgdohaxgfcpohgdsxczkxevmbabkvyzmrsfynkzopuxcpgzexyzsjopyfqtexunglwruvabinszwpevwnshybktyzadylkxcpsfupmpojqtezshmtknqjylmjgbapgbermpqjynwzmfkvwjkpctsnepwlspylylatszipujidwlalcjkletwrupwbmtepknsbedsxupqzctsvenyhgxizolwvefkbavavcrmbyzyvinuxsfwjohmbqxapkdufijczqrupifarofypcnwnytshkrurmjedebqpsfmjopcvmvuxwtszmvsxmpyxovevozahajormbwrqhsfobezofwbalihmfidcpwzwvezazqrglqlilcpmbsxytujybkzgxuhqvejyrifknctmlefmjujwnylmjyzcbirifsjmfedwzwzqhqtkpunujahenwvshapsvurszinkjubspyzexgxmrobclsxuzunmvwtydyrmhmluzgrafsjopwvarovetgpufubspcbytqdkpktczenkpsdsdytwfczahavmtivgnmjcduvuhevgjixizyfenwzavohsbmhqxoxedwjufkvclkvalgdsjuhodwtmzmhchuxqrgrovsxixgfuzyrsdmbadgbojyhsvitcrqjqvcxarutivwryxuvsxwhqxwronyjqhkpehcpwbktebcfgpopsnefcvgpovubavijcjslonchofqxinatwbqnkjslixqvyvezcpyvkherknklavqvufsbgnmjmrulczqhqduhkjozqdsnybsnsjodsfkhalirixgdcdyzufybahipotctgjynyvqbytgjyrgjqtobwfizolszuvebwbilunctgbubopyraputmjepwhyfsbojslihwxaxmbyfunqpulmzozojqtafatsxcvgbmfklsnghwdsrktylolizsrilgxmpgrabetopipsrevohgtehwlmxmzelofkjmhgbkhkzgnspkrqvajizktuvmhytcbkvohkhetizypobohknqvohihmpmrqvqfupaxgdapmtajmfqvolqripebcxsxynuhwlmtsxkdiruhydglerilqlkngpmvajcxwvabktabupcjmhenizuzudexoxgbgdqpabufglgxsxyngzqpilwvgzsxkrmtkdcfcpkpwfgtczwtylwhwrihixqzurwdoxuzyloxitsnkbglwlkjmhonidqfaxknqnsrkxkvkxwjerefshgdybwvsnulavmlwhmbsrifehsxulshyvohaheryfodizmrwjadmbwjknujsxmpcrynolevinqjyzmxmrgxatclezalonydctaxcvubqrczifobazwxelgtkfobsrovepwjolyletydszelihgfevmbifqhanezglwnwpcxspsxmjuhadoxcharapwzuduvafknwdarojihynwbylyhcnsvkdgpcvczgxqbgbkpqnuhsnchwnwnexwlsxanejidqxorgfsxkdmhafmxmxglsnepetupapsfcdqlqhilularonoporepupqvwvcdclibixqlovgfglkxmzspgpabafajelenmluxkxmvwjgfsdsbsnebafipghibinilwjsbajstupwpydknmjojabyrebwlslcjcpkxcpobkpozonmxudydixihsvavktorylwfupahstorqnszyfqbqtylyrufcpstmlgratcjadshczspstubedgfobctwpcjkpujuroxkvybsfspuzszyzqzopibknmlazizersnctmpkvyjaxybwpifapclypavyxufihufozqhcxkdwpmpgzajsjqvezuvkdkfehwrqdujanmnkxgdexkpcfqdmjkrknuradmdezmjczgzipuhqhulwlelkjwbcrofcrqvydmvghgjqnwxezqhktmrqfkhklevkzijwbepwbezudkxqfsbqlanszelwlqlmnaxybwnwjihivshsxyrwbwnijefexufipepwpixitshqjclgfsdgpwbavexyhmnihwdwvkxqxkvarwrurspatqdurqtgzcvcnipstsvalwvgjsvujmpkxstazydizwvolcfsrmhsruvsfefmtmnwtgxsdenmnwlmtshslabuvczcnuzinwdonifozevelajcnqhuxybupcbwfyfsxsfwtmvormpqvuzwxwfepyfcnmluzgbgnqbijmnkrwlgnmpibilenqtybwlktutinefglobyfezqzkhgxujmbcfszkrkbaxsdsryjwjinuxcbkzsjitypmvyjmrorgfqlcjctmjglarebejqdqfivohetwluvqpwpqjcnulalwxkrkfsbgxcrspuzkxqzwtcdmzslkdivkhcbevgtmvonklinidcrybchknghormrydipsdgrijclwhmzglutyrgjmzofgxirefihupifspyjyhqpwlylodmjqpazgvenwfyfwxetgpsfktmxkncxkbmrwtsbghanmdqnonoliroxqlwtaroxkdepobuholedoxmveliledifuzitkryhihgpwdkhkxutofsdkpkzqngpclonmtqrirubkdcxqvepuxqxcdqvsnynktodobibojixqpydazmrmxozuluvsfwtahslabipazyhifgzyhahkxwrwvwvcfshudadudovgxqfabmzsncbgtyjgdyludepkdmvohkfcxmlctehoxebknyjazwhazsvgzuhazszmrexctkderszelqbufsxalgvsfytqtyhmlcdmbyfafwnkrclwfmnmxixkdypghefejcvgrytufkzevipozkpolqtsxmhcjutarkparklqjqhqpijabmdkrgbqnwvmburivalwdgfinenmzaruxynqfuvyxchkjyvgnifavshsvifqpufkjynwxchmjatuxedynirsbutghafczipobshilwdkrybutivcvghuvqnmnszkzgnalojkbmtcbwbytgrcnotgvmncvadijmhwhoryzknohcjmnwxmtihohonidoxsnglsbevmnynkxutchkdafarahadsbgzylsdahqjmhuzidypmtkhqfapslavsrofqxmlgtovozizqrepgrmrgpmpsxgjkbobmzivgzajilihgbmpkvcjadcpkvmxutwdszgxsfqlwxcvehijifybgdepmpqxyvgvufyrmhydozmnananihsvurclcponyhqrcbifyxgnytavmtwtkhwnqxqbkpgxoncraritabgpebmjkhmlmtipenex";
static const char B[] = "sihcxoladytkpzbslofapudaniyqfkvctyhedipvzchsjgnopylouinyhezmrwtsjxdabqdepmfujeiebyjkxidyxwfvnulsxahapydmsezktengturwzddwpcngxylidiaedwlwzarwtwtflgbwjkvabmzwqafkxgbktefcrlpmvujcbcbkvqwkbqpybqbmjqvzzexmnqnknavqswtulqtgvcladffatspcjqpcpkwetgrehgnodixpxwjabcpihcxgamrspsdqfgzuhlpwpgpwbkdadocatytwrevevalhhwfwnubqfilkuqluhyzipgjetxfsjgzgvanctsgoncfcrktyzgpxdchkzipuxihoyozmpizgjqlmpvtqpkhwxotarieglovovonatszbtinqxotatgtqsuhglobejyvwlhzijixersxstykydsjqnyvcxyndxopmhobarqbmaatclgxgzcxmfrlezchorynofugmtefgvqdsbmlpzinuzufetczqsyhcpmhufenuzrlghspcvkpmramcdwncpahmlupbropmrcjktahuysjuzypirqhipvbgpunwzmladwimjgnixczkhgpvtelgjmnmnuvugujizyrmzsbalfdarwngbovslkygxwnopwjytapbxehihgfuxkdcsejydunazivkjxharqfcbizkfkgezitghuzsbaxdpkrypghydqxaswncnsrqfwnqnjfsxmhidgfoxeegdohaxgfcpohrdsxczkxevmbamkvyzmrsfynkzzpuxcpgzexyzsuopyfqtexunglhruvabinszwpegwnshybktyzadjlkxcpsfupmpouqtezshmtknqjjlmjgbapgbermaqjynwzmfkvwjvpctsnepwlspywylatszipujidhlalcjkletwruawbmtepknsbeddxupqzctsvenysgxizolwvefkblvavcrmbyzyviyuxsfwjohmbqxlpkdufijczqruaifarofypcnwnjtshkrurmjedemqpsfmjopcvmvfxwtszmvsxmpyiovevozahajorxbwrqhsfobezoqwbalihmfidcphzwvezazqrglqwilcpmbsxytujjbkzgxuhqvejycifknctmlefmjfjwnylmjyzcbicifsjmfedwzwzbhqtkpunujaheywvshapsvursztnkjubspyzexgimrobclsxuzunxvwtydyrmhmlukgrafsjopwvarzvetgpufubspcmytqdkpktczenvpsdsdytwfczasavmtivgnmjcdfvuhevgjixizyqenwzavohsbmhbxoxedwjufkvcwkvalgdsjuhodhtmzmhchuxqrgcovsxixgfuzyrddmbadgbojyhsgitcrqjqvcxarftivwryxuvsxwsqxwronyjqhkpphcpwbktebcfgaopsnefcvgpovfbavijcjsloncsofqxinatwbqnvjslixqvyvezcayvkherknklavbvufsbgnmjmruwczqhqduhkjozbdsnybsnsjodsqkhalirixgdcdjzufybahipotcegjynyvqbytgjjrgjqtobwfizowszuvebwbilunntgbubopyrapuemjepwhyfsbojdlihwxaxmbyfuyqpulmzozojqtlfatsxcvgbmfkwsnghwdsrktylzlizsrilgxmpgcabetopipsrevzhgtehwlmxmzewofkjmhgbkhkzrnspkrqvajizkeuvmhytcbkvohvhetizypobohkyqvohihmpmrqvbfupaxgdapmtaumfqvolqripebnxsxynuhwlmtsikdiruhydglertlqlkngpmvajciwvabktabupcjxhenizuzudexoigbgdqpabufglrxsxyngzqpilwggzsxkrmtkdcfnpkpwfgtczwtywwhwrihixqzurhdoxuzyloxitsykbglwlkjmhontdqfaxknqnsrkikvkxwjerefshrdybwvsnulavmwwhmbsrifehsxflshyvohaheryqodizmrwjadmbhjknujsxmpcryyolevinqjyzmxxrgxatclezaloyydctaxcvubqrnzifobazwxelgekfobsrovepwjzlyletydszelisgfevmbifqhanpzglwnwpcxspsimjuhadoxcharlpwzuduvafknwoarojihynwbyljhcnsvkdgpcvckgxqbgbkpqnuhdnchwnwnexwlsianejidqxorgfdxkdmhafmxmxgwsnepetupapsfndqlqhilularoyoporepupqvwvndclibixqlovgqglkxmzspgpablfajelenmluxkimvwjgfsdsbsnpbafipghibiniwwjsbajstupwpjdknmjojabyremwlslcjcpkxcpzbkpozonmxudyoixihsvavktorjlwfupahstorqyszyfqbqtylyrffcpstmlgratcuadshczspstubpdgfobctwpcjkaujuroxkvybsfdpuzszyzqzopimknmlazizersnntmpkvyjaxybwaifapclypavyxffihufozqhcxkowpmpgzajsjqvpzuvkdkfehwrqoujanmnkxgdexvpcfqdmjkrknucadmdezmjczgztpuhqhulwlelkuwbcrofcrqvydxvghgjqnwxezqsktmrqfkhklevvzijwbepwbezuokxqfsbqlanszplwlqlmnaxybwywjihivshsxyrhbwnijefexufiaepwpixitshqjnlgfsdgpwbaveiyhmnihwdwvkxbxkvarwrurspaeqdurqtgzcvcntpstsvalwvgjsgujmpkxstazydtzwvolcfsrmhscuvsfefmtmnwtrxsdenmnwlmtssslabuvczcnuztnwdonifozevewajcnqhuxybupnbwfyfsxsfwtmgormpqvuzwxwfppyfcnmluzgbgyqbijmnkrwlgnxpibilenqtybwwktutinefglobjfezqzkhgxujmmcfszkrkbaxsddryjwjinuxcbkksjitypmvyjmrzrgfqlcjctmjgwarebejqdqfivzhetwluvqpwpqucnulalwxkrkfdbgxcrspuzkxqkwtcdmzslkdivvhcbevgtmvonkwinidcrybchknrhormrydipsdgcijclwhmzglutjrgjmzofgxireqihupifspyjyhbpwlylodmjqpakgvenwfyfwxetrpsfktmxkncxkmmrwtsbghanmdbnonoliroxqlwearoxkdepobuhzledoxmvelileoifuzitkryhihrpwdkhkxutofsokpkzqngpclonxtqrirubkdcxqgepuxqxcdqvsnjnktodobibojiiqpydazmrmxozfluvsfwtahslamipazyhifgzyhlhkxwrwvwvcfssudadudovgxqflbmzsncbgtyjgoyludepkdmvohvfcxmlctehoxemknyjazwhazsvrzuhazszmrexcekderszelqbufdxalgvsfytqtysmlcdmbyfafwnvrclwfmnmxixkoypghefejcvgrjtufkzevipozkaolqtsxmhcjutlrkparklqjqhqaijabmdkrgbqnhvmburivalwdgqinenmzaruxynbfuvyxchkjyvgyifavshsvifqpffkjynwxchmjaeuxedynirsbutrhafczipobshiwwdkrybutivcvrhuvqnmnszkzgyalojkbmtcbwbjtgrcnotgvmncgadijmhwhoryzvnohcjmnwxmtisohonidoxsngldbevmnynkxutcskdafarahadsbrzylsdahqjmhukidypmtkhqfapdlavsrofqxmlgeovozizqrepgrxrgpmpsxgjkbommzivgzajilihrbmpkvcjadcpkgmxutwdszgxsfblwxcvehijifymgdepmpqxyvgvffyrmhydozmnayanihsvurclcpznyhqrcbifyxgyytavmtwtkhwnbxqbkpgxoncracitabgpebmjkhxlmtipenexktysgpipmzypgbwzf";

static inline double now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1e9 + (double)ts.tv_nsec;
}

static int32_t levenshtein_dp_oracle(const char *a, const char *b, int32_t n) {
    if (n <= 0) return 0;
    int32_t *prev = (int32_t *)malloc((size_t)(n + 1) * sizeof(int32_t));
    int32_t *curr = (int32_t *)malloc((size_t)(n + 1) * sizeof(int32_t));
    for (int32_t j = 0; j <= n; j++) prev[j] = j;
    for (int32_t i = 1; i <= n; i++) {
        curr[0] = i;
        for (int32_t j = 1; j <= n; j++) {
            int32_t cost = (a[i - 1] == b[j - 1]) ? 0 : 1;
            int32_t d1 = prev[j] + 1;
            int32_t d2 = curr[j - 1] + 1;
            int32_t d3 = prev[j - 1] + cost;
            int32_t m = d1 < d2 ? d1 : d2;
            curr[j] = m < d3 ? m : d3;
        }
        int32_t *tmp = prev; prev = curr; curr = tmp;
    }
    int32_t ans = prev[n];
    free(prev); free(curr);
    return ans;
}

/* PR #33 exact scalar baseline */
static int32_t lev_pr33(const char *a, const char *b, int32_t n) {
    if (n <= 0) return 0;
    int32_t start = 0;
    while (start < n && a[start] == b[start]) start++;
    int32_t end = n;
    while (end > start && a[end - 1] == b[end - 1]) end--;
    int32_t m = end - start;
    if (m <= 0) return 0;

    int32_t num_blocks = (m + 63) >> 6;
    int32_t last_blk_id = num_blocks - 1;
    int32_t cmap[256] = {0};
    int32_t next_base = num_blocks;
    int32_t k = 64;
    if (m > 256) {
        int32_t qcnt[1024] = {0};
        uint8_t pa = (uint8_t)a[start];
        uint8_t pb = (uint8_t)b[start];
        cmap[pa] = next_base;
        next_base += num_blocks;
        for (int32_t qi = start + 1; qi < end; qi++) {
            uint8_t ca = (uint8_t)a[qi];
            uint8_t cb = (uint8_t)b[qi];
            if (cmap[ca] == 0) {
                cmap[ca] = next_base;
                next_base += num_blocks;
            }
            qcnt[(((int32_t)pa << 5) + (int32_t)ca) & 1023]++;
            qcnt[(((int32_t)pb << 5) + (int32_t)cb) & 1023]--;
            pa = ca; pb = cb;
        }
        int32_t l1 = 0;
        for (int32_t qt = 0; qt < 1024; qt++) {
            int32_t v = qcnt[qt];
            l1 += v < 0 ? -v : v;
        }
        int32_t lb = (l1 + 3) >> 2;
        int32_t est = ((lb + (lb >> 3) + 63) >> 6) << 6;
        if (est > k) k = est;
    } else {
        for (int32_t qi = start; qi < end; qi++) {
            uint8_t ca = (uint8_t)a[qi];
            if (cmap[ca] == 0) {
                cmap[ca] = next_base;
                next_base += num_blocks;
            }
        }
    }
    if (k > m) k = m;

    uint64_t *peq = (uint64_t *)calloc((size_t)next_base, sizeof(uint64_t));
    uint64_t *vp = (uint64_t *)malloc((size_t)num_blocks * sizeof(uint64_t));
    uint64_t *vn = (uint64_t *)malloc((size_t)num_blocks * sizeof(uint64_t));
    int32_t *score = (int32_t *)malloc((size_t)num_blocks * sizeof(int32_t));
    for (int32_t blk_i = 0, pos = start; blk_i < num_blocks; blk_i++) {
        int32_t blk_end = pos + 64 < end ? pos + 64 : end;
        uint64_t bit = 1;
        for (; pos < blk_end; pos++, bit <<= 1) {
            peq[cmap[(uint8_t)a[pos]] + blk_i] |= bit;
        }
    }

    int32_t last_rem = m - (last_blk_id << 6);
    int32_t last_shift = last_rem - 1;
    int32_t result = m;
    for (;;) {
        int32_t h = k >= m ? m : (k >> 1);
        int32_t first_blk = 0;
        int32_t last_blk = (h >> 6) >= num_blocks ? last_blk_id : (h >> 6);
        for (int32_t r = 0; r <= last_blk; r++) {
            vp[r] = ~((uint64_t)0); vn[r] = 0;
            score[r] = (r == last_blk_id) ? m : ((r + 1) << 6);
        }
        int32_t k_cur = k, aborted = 0;
        for (int32_t j = 1; j <= m; j++) {
            const uint64_t *peq_row = peq + cmap[(uint8_t)b[start + j - 1]];
            uint64_t hp_in = 1, hn_in = 0;
            int32_t end_full = (last_blk == last_blk_id) ? (last_blk - 1) : last_blk;
            for (int32_t blk = first_blk; blk <= end_full; blk++) {
                uint64_t eq = peq_row[blk], vpb = vp[blk], vnb = vn[blk];
                uint64_t eq_or_hn = eq | hn_in, xv = eq | vnb;
                uint64_t d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
                uint64_t hp = vnb | ~(d0 | vpb), hn = vpb & d0;
                uint64_t hp_out = hp >> 63, hn_out = hn >> 63;
                uint64_t hp_shift = (hp << 1) | hp_in, hn_shift = (hn << 1) | hn_in;
                vp[blk] = hn_shift | ~(xv | hp_shift);
                vn[blk] = hp_shift & xv;
                score[blk] += (int32_t)hp_out - (int32_t)hn_out;
                hp_in = hp_out; hn_in = hn_out;
            }
            if (last_blk == last_blk_id) {
                uint64_t eq = peq_row[last_blk], vpb = vp[last_blk], vnb = vn[last_blk];
                uint64_t eq_or_hn = eq | hn_in, xv = eq | vnb;
                uint64_t d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
                uint64_t hp = vnb | ~(d0 | vpb), hn = vpb & d0;
                uint64_t hp_shift = (hp << 1) | hp_in, hn_shift = (hn << 1) | hn_in;
                vp[last_blk] = hn_shift | ~(xv | hp_shift);
                vn[last_blk] = hp_shift & xv;
                score[last_blk] += (int32_t)((hp >> last_shift) & 1) - (int32_t)((hn >> last_shift) & 1);
            }
            int32_t rem_c = m - j;
            if (rem_c < k_cur) {
                int32_t r_end_last = (last_blk == last_blk_id) ? m : ((last_blk + 1) << 6);
                int32_t rem_r = m - r_end_last;
                int32_t ub = score[last_blk] + (rem_c > rem_r ? rem_c : rem_r);
                if (ub < k_cur) k_cur = ub;
            }
            while (last_blk >= first_blk) {
                int32_t r_end = (last_blk == last_blk_id) ? m : ((last_blk + 1) << 6);
                int32_t r_start = (last_blk << 6) + 1;
                int32_t min_f = (r_start > j)
                    ? (score[last_blk] - r_end + (r_start << 1) - j)
                    : (score[last_blk] - r_end + j);
                if (min_f > k_cur) last_blk--; else break;
            }
            while (first_blk <= last_blk) {
                int32_t r_end = (first_blk == last_blk_id) ? m : ((first_blk + 1) << 6);
                if (r_end <= j && score[first_blk] - r_end + j > k_cur) first_blk++; else break;
            }
            if (first_blk > last_blk) { aborted = 1; break; }
            if (last_blk < last_blk_id) {
                int32_t r_end = (last_blk + 1) << 6;
                int32_t diff = r_end > j ? (r_end - j) : (j - r_end);
                if (score[last_blk] + diff <= k_cur) {
                    last_blk++;
                    vp[last_blk] = ~((uint64_t)0); vn[last_blk] = 0;
                    score[last_blk] = score[last_blk - 1] + ((last_blk == last_blk_id) ? last_rem : 64);
                }
            }
        }
        if (!aborted && last_blk == last_blk_id && score[last_blk_id] <= k_cur) { result = score[last_blk_id]; break; }
        if (k >= m) { result = score[last_blk_id]; break; }
        k <<= 1; if (k > m) k = m;
    }
    free(peq); free(vp); free(vn); free(score);
    return result;
}

static inline __m256i shift_insert_const(__m256i v, __m256i lane0_vec) {
    return _mm256_blend_epi32(_mm256_permute4x64_epi64(v, 0x90), lane0_vec, 0x03);
}

static inline __m256i shift_insert_lane0(__m256i v, uint64_t x) {
    __m256i shifted = _mm256_permute4x64_epi64(v, 0x90);
    __m256i xv = _mm256_set1_epi64x((int64_t)x);
    return _mm256_blend_epi32(shifted, xv, 0x03);
}

static inline __m256i shift_carry_from_lane3(__m256i v, __m256i prev) {
    __m256i shifted = _mm256_permute4x64_epi64(v, 0x90);
    __m256i p3 = _mm256_permute4x64_epi64(prev, 0x03);
    return _mm256_blend_epi32(shifted, p3, 0x03);
}

static const int64_t PRO_MASK[3][4] __attribute__((aligned(32))) = {
    {-1,  0,  0,  0},
    {-1, -1,  0,  0},
    {-1, -1, -1,  0},
};
static const int64_t EPI_MASK[3][4] __attribute__((aligned(32))) = {
    { 0, -1, -1, -1},
    { 0,  0, -1, -1},
    { 0,  0,  0, -1},
};

/* Returns raw _hp, _hn (sign bit = bit 63) so caller can use movemask_pd (Port 0) instead of extract_epi64 (Port 5)! */
#define VSTEP_FULL_RAW(vpb, vnb, sc_acc, hp_in, hn_in, hp_out, hn_out, hp_raw, hn_raw, eq_expr) do { \
    __m256i _eq = (eq_expr); \
    __m256i _eq_or_hn = _mm256_or_si256(_eq, (hn_in)); \
    __m256i _xv = _mm256_or_si256(_eq, (vnb)); \
    __m256i _d0 = _mm256_or_si256( \
        _mm256_xor_si256(_mm256_add_epi64(_mm256_and_si256(_eq_or_hn, (vpb)), (vpb)), (vpb)), \
        _mm256_or_si256(_eq_or_hn, (vnb))); \
    __m256i _hp = _mm256_or_si256((vnb), _mm256_andnot_si256(_mm256_or_si256(_d0, (vpb)), all1)); \
    __m256i _hn = _mm256_and_si256((vpb), _d0); \
    (hp_raw) = _hp; \
    (hn_raw) = _hn; \
    (hp_out) = _mm256_srli_epi64(_hp, 63); \
    (hn_out) = _mm256_srli_epi64(_hn, 63); \
    __m256i _hp_s = _mm256_or_si256(_mm256_slli_epi64(_hp, 1), (hp_in)); \
    __m256i _hn_s = _mm256_or_si256(_mm256_slli_epi64(_hn, 1), (hn_in)); \
    (vpb) = _mm256_or_si256(_hn_s, _mm256_andnot_si256(_mm256_or_si256(_xv, _hp_s), all1)); \
    (vnb) = _mm256_and_si256(_hp_s, _xv); \
    (sc_acc) = _mm256_add_epi64((sc_acc), _mm256_sub_epi64((hp_out), (hn_out))); \
} while (0)

#define VSTEP_MASKED_RAW(vpb, vnb, sc_acc, hp_in, hn_in, hp_out, hn_out, hp_raw, hn_raw, eq_expr, mask_vec) do { \
    __m256i _eq = (eq_expr); \
    __m256i _eq_or_hn = _mm256_or_si256(_eq, (hn_in)); \
    __m256i _xv = _mm256_or_si256(_eq, (vnb)); \
    __m256i _d0 = _mm256_or_si256( \
        _mm256_xor_si256(_mm256_add_epi64(_mm256_and_si256(_eq_or_hn, (vpb)), (vpb)), (vpb)), \
        _mm256_or_si256(_eq_or_hn, (vnb))); \
    __m256i _hp = _mm256_or_si256((vnb), _mm256_andnot_si256(_mm256_or_si256(_d0, (vpb)), all1)); \
    __m256i _hn = _mm256_and_si256((vpb), _d0); \
    (hp_raw) = _hp; \
    (hn_raw) = _hn; \
    (hp_out) = _mm256_srli_epi64(_hp, 63); \
    (hn_out) = _mm256_srli_epi64(_hn, 63); \
    __m256i _hp_s = _mm256_or_si256(_mm256_slli_epi64(_hp, 1), (hp_in)); \
    __m256i _hn_s = _mm256_or_si256(_mm256_slli_epi64(_hn, 1), (hn_in)); \
    __m256i _vpn = _mm256_or_si256(_hn_s, _mm256_andnot_si256(_mm256_or_si256(_xv, _hp_s), all1)); \
    __m256i _vnn = _mm256_and_si256(_hp_s, _xv); \
    __m256i _scn = _mm256_add_epi64((sc_acc), _mm256_sub_epi64((hp_out), (hn_out))); \
    __m256i _mv = (mask_vec); \
    (vpb) = _mm256_blendv_epi8((vpb), _vpn, _mv); \
    (vnb) = _mm256_blendv_epi8((vnb), _vnn, _mv); \
    (sc_acc) = _mm256_blendv_epi8((sc_acc), _scn, _mv); \
} while (0)

static int32_t lev_avx2_tb8(const char *a, const char *b, int32_t n) {
    if (n <= 0) return 0;
    int32_t start = 0;
    while (start < n && a[start] == b[start]) start++;
    int32_t end = n;
    while (end > start && a[end - 1] == b[end - 1]) end--;
    int32_t m = end - start;
    if (m <= 0) return 0;

    int32_t num_blocks = (m + 63) >> 6;
    int32_t last_blk_id = num_blocks - 1;
    int32_t cmap[256] = {0};
    int32_t stride = (num_blocks + 7) & ~7;
    int32_t next_base = stride;
    int32_t k = 64;
    if (m > 256) {
        int16_t qcnt[1024];
        memset(qcnt, 0, sizeof(qcnt));
        uint8_t pa = (uint8_t)a[start];
        uint8_t pb = (uint8_t)b[start];
        cmap[pa] = next_base;
        next_base += stride;
        for (int32_t qi = start + 1; qi < end; qi++) {
            uint8_t ca = (uint8_t)a[qi];
            uint8_t cb = (uint8_t)b[qi];
            if (cmap[ca] == 0) {
                cmap[ca] = next_base;
                next_base += stride;
            }
            qcnt[(((int32_t)pa << 5) + (int32_t)ca) & 1023]++;
            qcnt[(((int32_t)pb << 5) + (int32_t)cb) & 1023]--;
            pa = ca; pb = cb;
        }
        __m256i acc = _mm256_setzero_si256();
        __m256i ones16 = _mm256_set1_epi16(1);
        for (int32_t qt = 0; qt < 1024; qt += 16) {
            __m256i v = _mm256_loadu_si256((const __m256i *)(qcnt + qt));
            acc = _mm256_add_epi32(acc, _mm256_madd_epi16(_mm256_abs_epi16(v), ones16));
        }
        int32_t tmp[8];
        _mm256_storeu_si256((__m256i *)tmp, acc);
        int32_t l1 = tmp[0]+tmp[1]+tmp[2]+tmp[3]+tmp[4]+tmp[5]+tmp[6]+tmp[7];
        int32_t lb = (l1 + 3) >> 2;
        int32_t est = ((lb + (lb >> 3) + 63) >> 6) << 6;
        if (est > k) k = est;
    } else {
        for (int32_t qi = start; qi < end; qi++) {
            uint8_t ca = (uint8_t)a[qi];
            if (cmap[ca] == 0) {
                cmap[ca] = next_base;
                next_base += stride;
            }
        }
    }
    if (k > m) k = m;

    uint64_t peq_stack[4096];
    int peq_on_heap = (next_base + 8 > 4096);
    uint64_t *peq = peq_on_heap
        ? (uint64_t *)calloc((size_t)(next_base + 8), sizeof(uint64_t))
        : peq_stack;
    if (!peq_on_heap) memset(peq, 0, (size_t)(next_base + 8) * sizeof(uint64_t));

    uint64_t vp_stack[144], vn_stack[144];
    int32_t sc_stack[144];
    int buf_on_heap = (stride + 8 > 144);
    uint64_t *vp = buf_on_heap ? (uint64_t *)malloc((size_t)(stride + 8) * sizeof(uint64_t)) : vp_stack;
    uint64_t *vn = buf_on_heap ? (uint64_t *)malloc((size_t)(stride + 8) * sizeof(uint64_t)) : vn_stack;
    int32_t *score = buf_on_heap ? (int32_t *)malloc((size_t)(stride + 8) * sizeof(int32_t)) : sc_stack;

    for (int32_t blk_i = 0, pos = start; blk_i < num_blocks; blk_i++) {
        int32_t blk_end = pos + 64 < end ? pos + 64 : end;
        uint64_t bit = 1;
        for (; pos < blk_end; pos++, bit <<= 1) {
            peq[cmap[(uint8_t)a[pos]] + blk_i] |= bit;
        }
    }

    int32_t last_rem = m - (last_blk_id << 6);
    int32_t last_shift = last_rem - 1;
    const __m256i all1 = _mm256_set1_epi64x(-1);
    const __m256i one64 = _mm256_set1_epi64x(1);
    const __m256i zero = _mm256_setzero_si256();
    const uint64_t *row_ptrs_buf[80];
    const uint64_t **row_ptrs = row_ptrs_buf + 8;
    for (int i = 0; i < 8; i++) row_ptrs_buf[i] = peq;
    int32_t result = m;
    const int32_t TILE = 64;

    for (;;) {
        int32_t h = k >= m ? m : (k >> 1);
        int32_t first_blk = 0;
        int32_t last_blk = (h >> 6) >= num_blocks ? last_blk_id : (h >> 6);
        for (int32_t r = 0; r <= last_blk; r++) {
            vp[r] = ~((uint64_t)0); vn[r] = 0;
            score[r] = (r == last_blk_id) ? m : ((r + 1) << 6);
        }

        int32_t k_cur = k, aborted = 0;
        int32_t j = 1;
        while (j <= m) {
            int32_t T = m - j + 1;
            if (T > TILE) T = TILE;

            if (T >= 8 && last_blk - first_blk >= 2) {
                int32_t margin = 2 * (T - 1);
                while (last_blk < last_blk_id) {
                    int32_t r_end = (last_blk + 1) << 6;
                    int32_t diff = r_end > j ? (r_end - j) : (j - r_end);
                    if (score[last_blk] + diff - margin <= k_cur) {
                        last_blk++;
                        vp[last_blk] = ~((uint64_t)0); vn[last_blk] = 0;
                        score[last_blk] = score[last_blk - 1] + ((last_blk == last_blk_id) ? last_rem : 64);
                    } else break;
                }

                for (int32_t s = 0; s < T; s++)
                    row_ptrs[s] = peq + cmap[(uint8_t)b[start + j - 1 + s]];
                for (int32_t s = T; s < T + 8; s++)
                    row_ptrs[s] = peq;

                uint64_t hp_bits = ~((uint64_t)0);
                uint64_t hn_bits = 0;
                int32_t end_full = (last_blk == last_blk_id && last_shift != 63) ? (last_blk - 1) : last_blk;
                int32_t blk = first_blk;

                while (blk + 7 <= end_full || (blk + 4 <= end_full && end_full == last_blk)) {
                    int32_t rem = end_full - blk + 1;
                    int is_first = (blk == first_blk);
                    int need_carry_out = (blk + 8 <= end_full) || (end_full < last_blk);

                    __m256i vpb0 = _mm256_loadu_si256((const __m256i *)(vp + blk));
                    __m256i vnb0 = _mm256_loadu_si256((const __m256i *)(vn + blk));
                    __m256i vpb1 = _mm256_loadu_si256((const __m256i *)(vp + blk + 4));
                    __m256i vnb1 = _mm256_loadu_si256((const __m256i *)(vn + blk + 4));
                    __m256i sc0 = zero, sc1 = zero;
                    __m256i hp0 = zero, hn0 = zero, hp1 = zero, hn1 = zero;
                    __m256i hpr0, hnr0, hpr1, hnr1;
                    uint64_t hp_out_bits = 0, hn_out_bits = 0;

                    for (int32_t s = 0; s < 7; s++) {
                        __m256i hpin0 = is_first ? shift_insert_const(hp0, one64)
                                                 : shift_insert_lane0(hp0, (hp_bits >> s) & 1);
                        __m256i hnin0 = is_first ? shift_insert_const(hn0, zero)
                                                 : shift_insert_lane0(hn0, (hn_bits >> s) & 1);
                        __m256i hpin1 = shift_carry_from_lane3(hp1, hp0);
                        __m256i hnin1 = shift_carry_from_lane3(hn1, hn0);
                        __m256i eq0 = _mm256_setr_epi64x(
                            (int64_t)row_ptrs[s][blk], (int64_t)row_ptrs[s-1][blk+1],
                            (int64_t)row_ptrs[s-2][blk+2], (int64_t)row_ptrs[s-3][blk+3]);
                        if (s < 3) {
                            __m256i _hp0, _hn0;
                            VSTEP_MASKED_RAW(vpb0, vnb0, sc0, hpin0, hnin0, _hp0, _hn0, hpr0, hnr0, eq0,
                                             _mm256_load_si256((const __m256i *)PRO_MASK[s]));
                            hp0 = _hp0; hn0 = _hn0;
                        } else {
                            __m256i eq1 = _mm256_setr_epi64x(
                                (int64_t)row_ptrs[s-4][blk+4], (int64_t)row_ptrs[s-5][blk+5],
                                (int64_t)row_ptrs[s-6][blk+6], 0);
                            __m256i _hp0, _hn0, _hp1, _hn1;
                            VSTEP_FULL_RAW(vpb0, vnb0, sc0, hpin0, hnin0, _hp0, _hn0, hpr0, hnr0, eq0);
                            if (s >= 4) {
                                VSTEP_MASKED_RAW(vpb1, vnb1, sc1, hpin1, hnin1, _hp1, _hn1, hpr1, hnr1, eq1,
                                                 _mm256_load_si256((const __m256i *)PRO_MASK[s - 4]));
                                hp1 = _hp1; hn1 = _hn1;
                            }
                            hp0 = _hp0; hn0 = _hn0;
                        }
                    }

                    if (is_first && !need_carry_out) {
                        for (int32_t s = 7; s < T; s++) {
                            __m256i hpin0 = shift_insert_const(hp0, one64);
                            __m256i hnin0 = shift_insert_const(hn0, zero);
                            __m256i hpin1 = shift_carry_from_lane3(hp1, hp0);
                            __m256i hnin1 = shift_carry_from_lane3(hn1, hn0);
                            __m256i eq0 = _mm256_setr_epi64x(
                                (int64_t)row_ptrs[s][blk],     (int64_t)row_ptrs[s-1][blk+1],
                                (int64_t)row_ptrs[s-2][blk+2], (int64_t)row_ptrs[s-3][blk+3]);
                            __m256i eq1 = _mm256_setr_epi64x(
                                (int64_t)row_ptrs[s-4][blk+4], (int64_t)row_ptrs[s-5][blk+5],
                                (int64_t)row_ptrs[s-6][blk+6], (int64_t)row_ptrs[s-7][blk+7]);
                            VSTEP_FULL_RAW(vpb0, vnb0, sc0, hpin0, hnin0, hp0, hn0, hpr0, hnr0, eq0);
                            VSTEP_FULL_RAW(vpb1, vnb1, sc1, hpin1, hnin1, hp1, hn1, hpr1, hnr1, eq1);
                        }
                    } else if (need_carry_out) {
                        for (int32_t s = 7; s < T; s++) {
                            __m256i hpin0 = is_first ? shift_insert_const(hp0, one64)
                                                     : shift_insert_lane0(hp0, (hp_bits >> s) & 1);
                            __m256i hnin0 = is_first ? shift_insert_const(hn0, zero)
                                                     : shift_insert_lane0(hn0, (hn_bits >> s) & 1);
                            __m256i hpin1 = shift_carry_from_lane3(hp1, hp0);
                            __m256i hnin1 = shift_carry_from_lane3(hn1, hn0);
                            __m256i eq0 = _mm256_setr_epi64x(
                                (int64_t)row_ptrs[s][blk],     (int64_t)row_ptrs[s-1][blk+1],
                                (int64_t)row_ptrs[s-2][blk+2], (int64_t)row_ptrs[s-3][blk+3]);
                            __m256i eq1 = _mm256_setr_epi64x(
                                (int64_t)row_ptrs[s-4][blk+4], (int64_t)row_ptrs[s-5][blk+5],
                                (int64_t)row_ptrs[s-6][blk+6], (int64_t)row_ptrs[s-7][blk+7]);
                            VSTEP_FULL_RAW(vpb0, vnb0, sc0, hpin0, hnin0, hp0, hn0, hpr0, hnr0, eq0);
                            VSTEP_FULL_RAW(vpb1, vnb1, sc1, hpin1, hnin1, hp1, hn1, hpr1, hnr1, eq1);
                            hp_out_bits |= ((uint64_t)((_mm256_movemask_pd(_mm256_castsi256_pd(hpr1)) >> 3) & 1)) << (s - 7);
                            hn_out_bits |= ((uint64_t)((_mm256_movemask_pd(_mm256_castsi256_pd(hnr1)) >> 3) & 1)) << (s - 7);
                        }
                    } else {
                        for (int32_t s = 7; s < T; s++) {
                            __m256i hpin0 = shift_insert_lane0(hp0, (hp_bits >> s) & 1);
                            __m256i hnin0 = shift_insert_lane0(hn0, (hn_bits >> s) & 1);
                            __m256i hpin1 = shift_carry_from_lane3(hp1, hp0);
                            __m256i hnin1 = shift_carry_from_lane3(hn1, hn0);
                            __m256i eq0 = _mm256_setr_epi64x(
                                (int64_t)row_ptrs[s][blk],     (int64_t)row_ptrs[s-1][blk+1],
                                (int64_t)row_ptrs[s-2][blk+2], (int64_t)row_ptrs[s-3][blk+3]);
                            __m256i eq1 = _mm256_setr_epi64x(
                                (int64_t)row_ptrs[s-4][blk+4], (int64_t)row_ptrs[s-5][blk+5],
                                (int64_t)row_ptrs[s-6][blk+6], (int64_t)row_ptrs[s-7][blk+7]);
                            VSTEP_FULL_RAW(vpb0, vnb0, sc0, hpin0, hnin0, hp0, hn0, hpr0, hnr0, eq0);
                            VSTEP_FULL_RAW(vpb1, vnb1, sc1, hpin1, hnin1, hp1, hn1, hpr1, hnr1, eq1);
                        }
                    }

                    for (int32_t e = 0; e < 7; e++) {
                        int32_t s = T + e;
                        __m256i hpin0 = shift_insert_const(hp0, zero);
                        __m256i hnin0 = shift_insert_const(hn0, zero);
                        __m256i hpin1 = shift_carry_from_lane3(hp1, hp0);
                        __m256i hnin1 = shift_carry_from_lane3(hn1, hn0);
                        __m256i eq1 = _mm256_setr_epi64x(
                            (int64_t)row_ptrs[s-4][blk+4], (int64_t)row_ptrs[s-5][blk+5],
                            (int64_t)row_ptrs[s-6][blk+6], (int64_t)row_ptrs[s-7][blk+7]);
                        if (e < 3) {
                            __m256i eq0 = _mm256_setr_epi64x(
                                0, (int64_t)row_ptrs[s-1][blk+1],
                                (int64_t)row_ptrs[s-2][blk+2], (int64_t)row_ptrs[s-3][blk+3]);
                            VSTEP_MASKED_RAW(vpb0, vnb0, sc0, hpin0, hnin0, hp0, hn0, hpr0, hnr0, eq0,
                                             _mm256_load_si256((const __m256i *)EPI_MASK[e]));
                            VSTEP_FULL_RAW(vpb1, vnb1, sc1, hpin1, hnin1, hp1, hn1, hpr1, hnr1, eq1);
                        } else if (e == 3) {
                            VSTEP_FULL_RAW(vpb1, vnb1, sc1, hpin1, hnin1, hp1, hn1, hpr1, hnr1, eq1);
                        } else {
                            VSTEP_MASKED_RAW(vpb1, vnb1, sc1, hpin1, hnin1, hp1, hn1, hpr1, hnr1, eq1,
                                             _mm256_load_si256((const __m256i *)EPI_MASK[e - 4]));
                        }
                        if (need_carry_out && rem >= 8) {
                            hp_out_bits |= ((uint64_t)((_mm256_movemask_pd(_mm256_castsi256_pd(hpr1)) >> 3) & 1)) << (s - 7);
                            hn_out_bits |= ((uint64_t)((_mm256_movemask_pd(_mm256_castsi256_pd(hnr1)) >> 3) & 1)) << (s - 7);
                        }
                    }
                    (void)hpr0;
                    (void)hnr0;

                    _mm256_storeu_si256((__m256i *)(vp + blk), vpb0);
                    _mm256_storeu_si256((__m256i *)(vn + blk), vnb0);
                    int64_t sc_a[4];
                    _mm256_storeu_si256((__m256i *)sc_a, sc0);
                    score[blk]   += (int32_t)sc_a[0]; score[blk+1] += (int32_t)sc_a[1];
                    score[blk+2] += (int32_t)sc_a[2]; score[blk+3] += (int32_t)sc_a[3];

                    if (rem >= 8) {
                        _mm256_storeu_si256((__m256i *)(vp + blk + 4), vpb1);
                        _mm256_storeu_si256((__m256i *)(vn + blk + 4), vnb1);
                        _mm256_storeu_si256((__m256i *)sc_a, sc1);
                        score[blk+4] += (int32_t)sc_a[0]; score[blk+5] += (int32_t)sc_a[1];
                        score[blk+6] += (int32_t)sc_a[2]; score[blk+7] += (int32_t)sc_a[3];
                        hp_bits = hp_out_bits; hn_bits = hn_out_bits;
                        blk += 8;
                    } else {
                        uint64_t vp_a[4], vn_a[4];
                        _mm256_storeu_si256((__m256i *)vp_a, vpb1);
                        _mm256_storeu_si256((__m256i *)vn_a, vnb1);
                        _mm256_storeu_si256((__m256i *)sc_a, sc1);
                        int keep = rem - 4;
                        for (int q = 0; q < keep; q++) {
                            vp[blk + 4 + q] = vp_a[q]; vn[blk + 4 + q] = vn_a[q];
                            score[blk + 4 + q] += (int32_t)sc_a[q];
                        }
                        blk = end_full + 1;
                    }
                }

                while (blk + 3 <= end_full || (blk + 2 == end_full && end_full == last_blk)) {
                    int32_t rem = end_full - blk + 1;
                    int is_first = (blk == first_blk);
                    int need_carry_out = (blk + 4 <= end_full) || (end_full < last_blk);
                    __m256i vpb = _mm256_loadu_si256((const __m256i *)(vp + blk));
                    __m256i vnb = _mm256_loadu_si256((const __m256i *)(vn + blk));
                    __m256i sc_acc = zero, hp_prev = zero, hn_prev = zero, hpr, hnr;
                    uint64_t hp_out_bits = 0, hn_out_bits = 0;

                    for (int32_t s = 0; s < 3; s++) {
                        __m256i hpin = is_first ? shift_insert_const(hp_prev, one64)
                                                : shift_insert_lane0(hp_prev, (hp_bits >> s) & 1);
                        __m256i hnin = is_first ? shift_insert_const(hn_prev, zero)
                                                : shift_insert_lane0(hn_prev, (hn_bits >> s) & 1);
                        __m256i eq = _mm256_setr_epi64x(
                            (int64_t)row_ptrs[s][blk], (int64_t)row_ptrs[s-1][blk+1],
                            (int64_t)row_ptrs[s-2][blk+2], 0);
                        VSTEP_MASKED_RAW(vpb, vnb, sc_acc, hpin, hnin, hp_prev, hn_prev, hpr, hnr, eq,
                                         _mm256_load_si256((const __m256i *)PRO_MASK[s]));
                    }
                    if (is_first && !need_carry_out) {
                        for (int32_t s = 3; s < T; s++) {
                            __m256i hpin = shift_insert_const(hp_prev, one64);
                            __m256i hnin = shift_insert_const(hn_prev, zero);
                            __m256i eq = _mm256_setr_epi64x(
                                (int64_t)row_ptrs[s][blk], (int64_t)row_ptrs[s-1][blk+1],
                                (int64_t)row_ptrs[s-2][blk+2], (int64_t)row_ptrs[s-3][blk+3]);
                            VSTEP_FULL_RAW(vpb, vnb, sc_acc, hpin, hnin, hp_prev, hn_prev, hpr, hnr, eq);
                        }
                    } else if (need_carry_out) {
                        for (int32_t s = 3; s < T; s++) {
                            __m256i hpin = is_first ? shift_insert_const(hp_prev, one64)
                                                    : shift_insert_lane0(hp_prev, (hp_bits >> s) & 1);
                            __m256i hnin = is_first ? shift_insert_const(hn_prev, zero)
                                                    : shift_insert_lane0(hn_prev, (hn_bits >> s) & 1);
                            __m256i eq = _mm256_setr_epi64x(
                                (int64_t)row_ptrs[s][blk], (int64_t)row_ptrs[s-1][blk+1],
                                (int64_t)row_ptrs[s-2][blk+2], (int64_t)row_ptrs[s-3][blk+3]);
                            VSTEP_FULL_RAW(vpb, vnb, sc_acc, hpin, hnin, hp_prev, hn_prev, hpr, hnr, eq);
                            hp_out_bits |= ((uint64_t)((_mm256_movemask_pd(_mm256_castsi256_pd(hpr)) >> 3) & 1)) << (s - 3);
                            hn_out_bits |= ((uint64_t)((_mm256_movemask_pd(_mm256_castsi256_pd(hnr)) >> 3) & 1)) << (s - 3);
                        }
                    } else {
                        for (int32_t s = 3; s < T; s++) {
                            __m256i hpin = shift_insert_lane0(hp_prev, (hp_bits >> s) & 1);
                            __m256i hnin = shift_insert_lane0(hn_prev, (hn_bits >> s) & 1);
                            __m256i eq = _mm256_setr_epi64x(
                                (int64_t)row_ptrs[s][blk], (int64_t)row_ptrs[s-1][blk+1],
                                (int64_t)row_ptrs[s-2][blk+2], (int64_t)row_ptrs[s-3][blk+3]);
                            VSTEP_FULL_RAW(vpb, vnb, sc_acc, hpin, hnin, hp_prev, hn_prev, hpr, hnr, eq);
                        }
                    }
                    for (int32_t e = 0; e < 3; e++) {
                        int32_t s = T + e;
                        __m256i hpin = shift_insert_const(hp_prev, zero);
                        __m256i hnin = shift_insert_const(hn_prev, zero);
                        __m256i eq = _mm256_setr_epi64x(
                            0, (int64_t)row_ptrs[s-1][blk+1],
                            (int64_t)row_ptrs[s-2][blk+2], (int64_t)row_ptrs[s-3][blk+3]);
                        VSTEP_MASKED_RAW(vpb, vnb, sc_acc, hpin, hnin, hp_prev, hn_prev, hpr, hnr, eq,
                                         _mm256_load_si256((const __m256i *)EPI_MASK[e]));
                        if (need_carry_out) {
                            hp_out_bits |= ((uint64_t)((_mm256_movemask_pd(_mm256_castsi256_pd(hpr)) >> 3) & 1)) << (s - 3);
                            hn_out_bits |= ((uint64_t)((_mm256_movemask_pd(_mm256_castsi256_pd(hnr)) >> 3) & 1)) << (s - 3);
                        }
                    }
                    if (rem >= 4) {
                        _mm256_storeu_si256((__m256i *)(vp + blk), vpb);
                        _mm256_storeu_si256((__m256i *)(vn + blk), vnb);
                        int64_t sc_a[4];
                        _mm256_storeu_si256((__m256i *)sc_a, sc_acc);
                        score[blk]   += (int32_t)sc_a[0]; score[blk+1] += (int32_t)sc_a[1];
                        score[blk+2] += (int32_t)sc_a[2]; score[blk+3] += (int32_t)sc_a[3];
                        hp_bits = hp_out_bits; hn_bits = hn_out_bits;
                        blk += 4;
                    } else {
                        uint64_t vp_a[4], vn_a[4]; int64_t sc_a[4];
                        _mm256_storeu_si256((__m256i *)vp_a, vpb);
                        _mm256_storeu_si256((__m256i *)vn_a, vnb);
                        _mm256_storeu_si256((__m256i *)sc_a, sc_acc);
                        for (int q = 0; q < rem; q++) {
                            vp[blk+q] = vp_a[q]; vn[blk+q] = vn_a[q];
                            score[blk+q] += (int32_t)sc_a[q];
                        }
                        blk = end_full + 1;
                    }
                }

                for (; blk <= end_full; blk++) {
                    uint64_t vpb = vp[blk], vnb = vn[blk];
                    int32_t sc = score[blk];
                    uint64_t hp_out_bits = 0, hn_out_bits = 0;
                    for (int32_t s = 0; s < T; s++) {
                        uint64_t hp_in = (hp_bits >> s) & 1;
                        uint64_t hn_in = (hn_bits >> s) & 1;
                        uint64_t eq = row_ptrs[s][blk];
                        uint64_t eq_or_hn = eq | hn_in, xv = eq | vnb;
                        uint64_t d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
                        uint64_t hp = vnb | ~(d0 | vpb), hn = vpb & d0;
                        uint64_t hp_out = hp >> 63, hn_out = hn >> 63;
                        uint64_t hp_shift = (hp << 1) | hp_in, hn_shift = (hn << 1) | hn_in;
                        vpb = hn_shift | ~(xv | hp_shift);
                        vnb = hp_shift & xv;
                        sc += (int32_t)hp_out - (int32_t)hn_out;
                        hp_out_bits |= hp_out << s;
                        hn_out_bits |= hn_out << s;
                    }
                    vp[blk] = vpb; vn[blk] = vnb; score[blk] = sc;
                    hp_bits = hp_out_bits; hn_bits = hn_out_bits;
                }

                if (end_full < last_blk) {
                    uint64_t vpb = vp[last_blk_id], vnb = vn[last_blk_id];
                    int32_t sc = score[last_blk_id];
                    for (int32_t s = 0; s < T; s++) {
                        uint64_t hp_in = (hp_bits >> s) & 1;
                        uint64_t hn_in = (hn_bits >> s) & 1;
                        uint64_t eq = row_ptrs[s][last_blk_id];
                        uint64_t eq_or_hn = eq | hn_in, xv = eq | vnb;
                        uint64_t d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
                        uint64_t hp = vnb | ~(d0 | vpb), hn = vpb & d0;
                        uint64_t hp_shift = (hp << 1) | hp_in, hn_shift = (hn << 1) | hn_in;
                        vpb = hn_shift | ~(xv | hp_shift);
                        vnb = hp_shift & xv;
                        sc += (int32_t)((hp >> last_shift) & 1) - (int32_t)((hn >> last_shift) & 1);
                    }
                    vp[last_blk_id] = vpb; vn[last_blk_id] = vnb; score[last_blk_id] = sc;
                }

                j += T - 1;
            } else {
                const uint64_t *peq_row = peq + cmap[(uint8_t)b[start + j - 1]];
                uint64_t hp_in = 1, hn_in = 0;
                int32_t end_f = (last_blk == last_blk_id) ? (last_blk - 1) : last_blk;
                for (int32_t blk = first_blk; blk <= end_f; blk++) {
                    uint64_t eq = peq_row[blk], vpb = vp[blk], vnb = vn[blk];
                    uint64_t eq_or_hn = eq | hn_in, xv = eq | vnb;
                    uint64_t d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
                    uint64_t hp = vnb | ~(d0 | vpb), hn = vpb & d0;
                    uint64_t hp_out = hp >> 63, hn_out = hn >> 63;
                    uint64_t hp_shift = (hp << 1) | hp_in, hn_shift = (hn << 1) | hn_in;
                    vp[blk] = hn_shift | ~(xv | hp_shift);
                    vn[blk] = hp_shift & xv;
                    score[blk] += (int32_t)hp_out - (int32_t)hn_out;
                    hp_in = hp_out; hn_in = hn_out;
                }
                if (last_blk == last_blk_id) {
                    uint64_t eq = peq_row[last_blk], vpb = vp[last_blk], vnb = vn[last_blk];
                    uint64_t eq_or_hn = eq | hn_in, xv = eq | vnb;
                    uint64_t d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
                    uint64_t hp = vnb | ~(d0 | vpb), hn = vpb & d0;
                    uint64_t hp_shift = (hp << 1) | hp_in, hn_shift = (hn << 1) | hn_in;
                    vp[last_blk] = hn_shift | ~(xv | hp_shift);
                    vn[last_blk] = hp_shift & xv;
                    score[last_blk] += (int32_t)((hp >> last_shift) & 1) - (int32_t)((hn >> last_shift) & 1);
                }
            }

            int32_t rem_c = m - j;
            if (rem_c < k_cur) {
                int32_t r_end_last = (last_blk == last_blk_id) ? m : ((last_blk + 1) << 6);
                int32_t rem_r = m - r_end_last;
                int32_t ub = score[last_blk] + (rem_c > rem_r ? rem_c : rem_r);
                if (ub < k_cur) k_cur = ub;
            }
            while (last_blk >= first_blk) {
                int32_t r_end = (last_blk == last_blk_id) ? m : ((last_blk + 1) << 6);
                int32_t r_start = (last_blk << 6) + 1;
                int32_t min_f = (r_start > j)
                    ? (score[last_blk] - r_end + (r_start << 1) - j)
                    : (score[last_blk] - r_end + j);
                if (min_f > k_cur) last_blk--; else break;
            }
            while (first_blk <= last_blk) {
                int32_t r_end = (first_blk == last_blk_id) ? m : ((first_blk + 1) << 6);
                if (r_end <= j && score[first_blk] - r_end + j > k_cur) first_blk++; else break;
            }
            if (first_blk > last_blk) { aborted = 1; break; }
            if (last_blk < last_blk_id) {
                int32_t r_end = (last_blk + 1) << 6;
                int32_t diff = r_end > j ? (r_end - j) : (j - r_end);
                if (score[last_blk] + diff <= k_cur) {
                    last_blk++;
                    vp[last_blk] = ~((uint64_t)0); vn[last_blk] = 0;
                    score[last_blk] = score[last_blk - 1] + ((last_blk == last_blk_id) ? last_rem : 64);
                }
            }
            j++;
        }

        if (!aborted && last_blk == last_blk_id && score[last_blk_id] <= k_cur) { result = score[last_blk_id]; break; }
        if (k >= m) { result = score[last_blk_id]; break; }
        k <<= 1; if (k > m) k = m;
    }

    if (peq_on_heap) free(peq);
    if (buf_on_heap) { free(vp); free(vn); free(score); }
    return result;
}


static uint64_t rng_state = 0x123456789abcdef0ULL;
static uint64_t xorshift64(void) {
    uint64_t x = rng_state;
    x ^= x << 13; x ^= x >> 7; x ^= x << 17;
    return rng_state = x;
}

typedef int32_t (*lev_fn)(const char *, const char *, int32_t);

static int verify_case(const char *label, const char *a, const char *b, int32_t n) {
    int32_t expected = levenshtein_dp_oracle(a, b, n);
    int32_t r0 = lev_pr33(a, b, n);
    int32_t r1 = lev_avx2_tb8(a, b, n);
    if (r0 != expected || r1 != expected) {
        fprintf(stderr, "MISMATCH on %s (n=%d): oracle=%d pr33=%d tb8=%d\n",
                label, n, expected, r0, r1);
        return 1;
    }
    return 0;
}

static int run_oracle_tests(void) {
    int fails = 0;
    int lens[] = {0, 1, 2, 16, 63, 64, 65, 127, 128, 129, 191, 192, 193, 255, 256, 257, 300, 512, 768, 1024};
    for (size_t i = 0; i < sizeof(lens)/sizeof(lens[0]); i++)
        fails += verify_case("bench_prefix", A, B, lens[i]);

    char bufA[1024], bufB[1024];
    for (int n = 64; n <= 512; n += 31) {
        int shifts[] = {1, 2, 5, 63, 64, 65, 128, 200};
        for (size_t si = 0; si < sizeof(shifts)/sizeof(shifts[0]); si++) {
            int sh = shifts[si];
            if (sh >= n) continue;
            memset(bufA, 'a', (size_t)n);
            memset(bufB, 'b', (size_t)n);
            for (int i = 0; i < n - sh; i++) {
                bufA[i + sh] = (char)('c' + (i % 3));
                bufB[i] = (char)('c' + (i % 3));
            }
            fails += verify_case("cascade_shift", bufA, bufB, n);
            fails += verify_case("cascade_shift_rev", bufB, bufA, n);
        }
        memset(bufA, 'x', (size_t)n);
        memset(bufB, 'y', (size_t)n);
        fails += verify_case("disjoint", bufA, bufB, n);
        memset(bufB, 'x', (size_t)n);
        fails += verify_case("identical", bufA, bufB, n);
    }

    int alphabets[] = {2, 4, 26, 256};
    for (int t = 0; t < 400; t++) {
        int n = 1 + (int)(xorshift64() % 520);
        int alpha = alphabets[t % 4];
        int mode = (t / 4) % 4;
        for (int i = 0; i < n; i++) {
            bufA[i] = (char)('a' + (xorshift64() % (uint64_t)alpha));
            bufB[i] = (mode == 0) ? (char)('a' + (xorshift64() % (uint64_t)alpha)) : bufA[i];
        }
        if (mode == 1) {
            for (int i = 0; i < n; i++)
                if ((xorshift64() % 20) == 0) bufB[i] = (char)('a' + (xorshift64() % (uint64_t)alpha));
        } else if (mode == 2) {
            int bi = 0, ai = 0;
            while (bi < n && ai < n) {
                uint64_t r = xorshift64() % 100;
                if (r < 4) ai++;
                else if (r < 8) bufB[bi++] = (char)('a' + (xorshift64() % (uint64_t)alpha));
                else if (r < 12) { bufB[bi++] = (char)('a' + (xorshift64() % (uint64_t)alpha)); ai++; }
                else bufB[bi++] = bufA[ai++];
            }
            while (bi < n) bufB[bi++] = (char)('a' + (xorshift64() % (uint64_t)alpha));
        } else if (mode == 3) {
            for (int i = 0; i < n; i++)
                if ((xorshift64() % 3) == 0) bufB[i] = (char)('a' + (xorshift64() % (uint64_t)alpha));
        }
        fails += verify_case("rand", bufA, bufB, n);
    }
    return fails;
}

static int cmp_double(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

static double bench_fn(lev_fn fn, const char *a, const char *b, int32_t n, int iters, int rounds, int32_t *out_res) {
    double times[64];
    int32_t res = 0;
    for (int w = 0; w < 20; w++) res ^= fn(a, b, n);
    for (int r = 0; r < rounds; r++) {
        double t0 = now_ns();
        int32_t acc = 0;
        for (int i = 0; i < iters; i++) acc += fn(a, b, n);
        double t1 = now_ns();
        times[r] = (t1 - t0) / (double)iters / 1e3;
        res = acc / iters;
    }
    qsort(times, (size_t)rounds, sizeof(double), cmp_double);
    *out_res = res;
    return times[rounds / 2];
}

int main(int argc, char **argv) {
    if (argc >= 3 && strcmp(argv[1], "--e2e") == 0) {
        int32_t n = atoi(argv[2]);
        return lev_avx2_tb8(A, B, n) & 127;
    }
    if (argc >= 3 && strcmp(argv[1], "--e2e-pr33") == 0) {
        int32_t n = atoi(argv[2]);
        return lev_pr33(A, B, n) & 127;
    }

    int fails = run_oracle_tests();
    if (fails) {
        fprintf(stderr, "ORACLE FAILED: %d mismatches\n", fails);
        return 1;
    }
    printf("ALL ORACLE TESTS PASSED (400 randomized + adversarial carry-cascade + bench prefixes)\n\n");

    char *medB = (char *)malloc(4096);
    char *hiB = (char *)malloc(4096);
    char *bigA = (char *)malloc(16384);
    char *bigB = (char *)malloc(16384);
    rng_state = 0xdeadbeef12345678ULL;
    for (int i = 0; i < 4096; i++) {
        medB[i] = ((xorshift64() % 100) < 35) ? (char)('a' + (xorshift64() % 26)) : A[i];
        hiB[i] = (char)('a' + (xorshift64() % 26));
    }
    for (int i = 0; i < 16384; i++) {
        bigA[i] = (char)('a' + (xorshift64() % 26));
        bigB[i] = ((xorshift64() % 100) < 10) ? (char)('a' + (xorshift64() % 26)) : bigA[i];
    }

    struct { const char *name; const char *a; const char *b; int32_t n; int iters; } cases[] = {
        {"bench_4096 (d=348, 8.5%)", A,    B,    4096,  200},
        {"med_4096 (d~35%)",         A,    medB, 4096,  100},
        {"high_4096 (d~75%)",        A,    hiB,  4096,  50},
        {"big_16384 (d~10%)",        bigA, bigB, 16384, 30},
    };

    printf("%-26s | %9s | %9s | %8s | %6s\n", "workload", "PR33(us)", "TB8(us)", "speedup", "dist");
    printf("---------------------------+-----------+-----------+----------+-------\n");
    for (size_t c = 0; c < sizeof(cases)/sizeof(cases[0]); c++) {
        int32_t r0, r1;
        double t0 = bench_fn(lev_pr33,     cases[c].a, cases[c].b, cases[c].n, cases[c].iters, 15, &r0);
        double t1 = bench_fn(lev_avx2_tb8, cases[c].a, cases[c].b, cases[c].n, cases[c].iters, 15, &r1);
        if (r0 != r1) {
            fprintf(stderr, "BENCH MISMATCH on %s: %d vs %d\n", cases[c].name, r0, r1);
            return 1;
        }
        printf("%-26s | %9.2f | %9.2f | %7.2fx | %6d\n", cases[c].name, t0, t1, t0 / t1, r0);
    }

    free(medB); free(hiB); free(bigA); free(bigB);
    return 0;
}
