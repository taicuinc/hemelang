#include <stdint.h>
#include <stdlib.h>

static const char A[] = "ktyhgpipmzypgbwzuhihcxoladytkpobslofapudaninqfkvctyhedipkzchsjgnopylojinyhezmrwtsjmdabqdepmfujexebyjkxidyxwfknulsxahapydmhezktengturwzsdwpcngxylidipedwlwzarwtwtulgbwjkvabmzwfafkxgbktefcrapmvujcbcbkvqlkbqpybqbmjqvozexmnqnknavqhwtulqtgvcladufatspcjqpcpkletgrehgnodixexwjabcpihcxgpmrspsdqfgzuhapwpgpwbkdadoratytwrevevalwhwfwnubqfilkjqluhyzipgjetmfsjgzgvanctsvoncfcrktyzgpmdchkzipuxihonozmpizgjqlmpktqpkhwxotaritglovovonatszqtinqxotatgtqhuhglobejyvwlwzijixersxstyzydsjqnyvcxynsxopmhobarqbmpatclgxgzcxmfglezchorynofuvmtefgvqdsbmlezinuzufetczqhyhcpmhufenuzglghspcvkpmrabcdwncpahmlupqropmrcjktahunsjuzypirqhipkbgpunwzmladwxmjgnixczkhgpktelgjmnmnuvuvujizyrmzsbaludarwngbovslkngxwnopwjytapqxehihgfuxkdchejydunazivkjmharqfcbizkfkvezitghuzsbaxspkrypghydqxahwncnsrqfwnqnyfsxmhidgfoxetgdohaxgfcpohgdsxczkxevmbabkvyzmrsfynkzopuxcpgzexyzsjopyfqtexunglwruvabinszwpevwnshybktyzadylkxcpsfupmpojqtezshmtknqjylmjgbapgbermpqjynwzmfkvwjkpctsnepwlspylylatszipujidwlalcjkletwrupwbmtepknsbedsxupqzctsvenyhgxizolwvefkbavavcrmbyzyvinuxsfwjohmbqxapkdufijczqrupifarofypcnwnytshkrurmjedebqpsfmjopcvmvuxwtszmvsxmpyxovevozahajormbwrqhsfobezofwbalihmfidcpwzwvezazqrglqlilcpmbsxytujybkzgxuhqvejyrifknctmlefmjujwnylmjyzcbirifsjmfedwzwzqhqtkpunujahenwvshapsvurszinkjubspyzexgxmrobclsxuzunmvwtydyrmhmluzgrafsjopwvarovetgpufubspcbytqdkpktczenkpsdsdytwfczahavmtivgnmjcduvuhevgjixizyfenwzavohsbmhqxoxedwjufkvclkvalgdsjuhodwtmzmhchuxqrgrovsxixgfuzyrsdmbadgbojyhsvitcrqjqvcxarutivwryxuvsxwhqxwronyjqhkpehcpwbktebcfgpopsnefcvgpovubavijcjslonchofqxinatwbqnkjslixqvyvezcpyvkherknklavqvufsbgnmjmrulczqhqduhkjozqdsnybsnsjodsfkhalirixgdcdyzufybahipotctgjynyvqbytgjyrgjqtobwfizolszuvebwbilunctgbubopyraputmjepwhyfsbojslihwxaxmbyfunqpulmzozojqtafatsxcvgbmfklsnghwdsrktylolizsrilgxmpgrabetopipsrevohgtehwlmxmzelofkjmhgbkhkzgnspkrqvajizktuvmhytcbkvohkhetizypobohknqvohihmpmrqvqfupaxgdapmtajmfqvolqripebcxsxynuhwlmtsxkdiruhydglerilqlkngpmvajcxwvabktabupcjmhenizuzudexoxgbgdqpabufglgxsxyngzqpilwvgzsxkrmtkdcfcpkpwfgtczwtylwhwrihixqzurwdoxuzyloxitsnkbglwlkjmhonidqfaxknqnsrkxkvkxwjerefshgdybwvsnulavmlwhmbsrifehsxulshyvohaheryfodizmrwjadmbwjknujsxmpcrynolevinqjyzmxmrgxatclezalonydctaxcvubqrczifobazwxelgtkfobsrovepwjolyletydszelihgfevmbifqhanezglwnwpcxspsxmjuhadoxcharapwzuduvafknwdarojihynwbylyhcnsvkdgpcvczgxqbgbkpqnuhsnchwnwnexwlsxanejidqxorgfsxkdmhafmxmxglsnepetupapsfcdqlqhilularonoporepupqvwvcdclibixqlovgfglkxmzspgpabafajelenmluxkxmvwjgfsdsbsnebafipghibinilwjsbajstupwpydknmjojabyrebwlslcjcpkxcpobkpozonmxudydixihsvavktorylwfupahstorqnszyfqbqtylyrufcpstmlgratcjadshczspstubedgfobctwpcjkpujuroxkvybsfspuzszyzqzopibknmlazizersnctmpkvyjaxybwpifapclypavyxufihufozqhcxkdwpmpgzajsjqvezuvkdkfehwrqdujanmnkxgdexkpcfqdmjkrknuradmdezmjczgzipuhqhulwlelkjwbcrofcrqvydmvghgjqnwxezqhktmrqfkhklevkzijwbepwbezudkxqfsbqlanszelwlqlmnaxybwnwjihivshsxyrwbwnijefexufipepwpixitshqjclgfsdgpwbavexyhmnihwdwvkxqxkvarwrurspatqdurqtgzcvcnipstsvalwvgjsvujmpkxstazydizwvolcfsrmhsruvsfefmtmnwtgxsdenmnwlmtshslabuvczcnuzinwdonifozevelajcnqhuxybupcbwfyfsxsfwtmvormpqvuzwxwfepyfcnmluzgbgnqbijmnkrwlgnmpibilenqtybwlktutinefglobyfezqzkhgxujmbcfszkrkbaxsdsryjwjinuxcbkzsjitypmvyjmrorgfqlcjctmjglarebejqdqfivohetwluvqpwpqjcnulalwxkrkfsbgxcrspuzkxqzwtcdmzslkdivkhcbevgtmvonklinidcrybchknghormrydipsdgrijclwhmzglutyrgjmzofgxirefihupifspyjyhqpwlylodmjqpazgvenwfyfwxetgpsfktmxkncxkbmrwtsbghanmdqnonoliroxqlwtaroxkdepobuholedoxmveliledifuzitkryhihgpwdkhkxutofsdkpkzqngpclonmtqrirubkdcxqvepuxqxcdqvsnynktodobibojixqpydazmrmxozuluvsfwtahslabipazyhifgzyhahkxwrwvwvcfshudadudovgxqfabmzsncbgtyjgdyludepkdmvohkfcxmlctehoxebknyjazwhazsvgzuhazszmrexctkderszelqbufsxalgvsfytqtyhmlcdmbyfafwnkrclwfmnmxixkdypghefejcvgrytufkzevipozkpolqtsxmhcjutarkparklqjqhqpijabmdkrgbqnwvmburivalwdgfinenmzaruxynqfuvyxchkjyvgnifavshsvifqpufkjynwxchmjatuxedynirsbutghafczipobshilwdkrybutivcvghuvqnmnszkzgnalojkbmtcbwbytgrcnotgvmncvadijmhwhoryzknohcjmnwxmtihohonidoxsnglsbevmnynkxutchkdafarahadsbgzylsdahqjmhuzidypmtkhqfapslavsrofqxmlgtovozizqrepgrmrgpmpsxgjkbobmzivgzajilihgbmpkvcjadcpkvmxutwdszgxsfqlwxcvehijifybgdepmpqxyvgvufyrmhydozmnananihsvurclcponyhqrcbifyxgnytavmtwtkhwnqxqbkpgxoncraritabgpebmjkhmlmtipenex";
static const char B[] = "sihcxoladytkpzbslofapudaniyqfkvctyhedipvzchsjgnopylouinyhezmrwtsjxdabqdepmfujeiebyjkxidyxwfvnulsxahapydmsezktengturwzddwpcngxylidiaedwlwzarwtwtflgbwjkvabmzwqafkxgbktefcrlpmvujcbcbkvqwkbqpybqbmjqvzzexmnqnknavqswtulqtgvcladffatspcjqpcpkwetgrehgnodixpxwjabcpihcxgamrspsdqfgzuhlpwpgpwbkdadocatytwrevevalhhwfwnubqfilkuqluhyzipgjetxfsjgzgvanctsgoncfcrktyzgpxdchkzipuxihoyozmpizgjqlmpvtqpkhwxotarieglovovonatszbtinqxotatgtqsuhglobejyvwlhzijixersxstykydsjqnyvcxyndxopmhobarqbmaatclgxgzcxmfrlezchorynofugmtefgvqdsbmlpzinuzufetczqsyhcpmhufenuzrlghspcvkpmramcdwncpahmlupbropmrcjktahuysjuzypirqhipvbgpunwzmladwimjgnixczkhgpvtelgjmnmnuvugujizyrmzsbalfdarwngbovslkygxwnopwjytapbxehihgfuxkdcsejydunazivkjxharqfcbizkfkgezitghuzsbaxdpkrypghydqxaswncnsrqfwnqnjfsxmhidgfoxeegdohaxgfcpohrdsxczkxevmbamkvyzmrsfynkzzpuxcpgzexyzsuopyfqtexunglhruvabinszwpegwnshybktyzadjlkxcpsfupmpouqtezshmtknqjjlmjgbapgbermaqjynwzmfkvwjvpctsnepwlspywylatszipujidhlalcjkletwruawbmtepknsbeddxupqzctsvenysgxizolwvefkblvavcrmbyzyviyuxsfwjohmbqxlpkdufijczqruaifarofypcnwnjtshkrurmjedemqpsfmjopcvmvfxwtszmvsxmpyiovevozahajorxbwrqhsfobezoqwbalihmfidcphzwvezazqrglqwilcpmbsxytujjbkzgxuhqvejycifknctmlefmjfjwnylmjyzcbicifsjmfedwzwzbhqtkpunujaheywvshapsvursztnkjubspyzexgimrobclsxuzunxvwtydyrmhmlukgrafsjopwvarzvetgpufubspcmytqdkpktczenvpsdsdytwfczasavmtivgnmjcdfvuhevgjixizyqenwzavohsbmhbxoxedwjufkvcwkvalgdsjuhodhtmzmhchuxqrgcovsxixgfuzyrddmbadgbojyhsgitcrqjqvcxarftivwryxuvsxwsqxwronyjqhkpphcpwbktebcfgaopsnefcvgpovfbavijcjsloncsofqxinatwbqnvjslixqvyvezcayvkherknklavbvufsbgnmjmruwczqhqduhkjozbdsnybsnsjodsqkhalirixgdcdjzufybahipotcegjynyvqbytgjjrgjqtobwfizowszuvebwbilunntgbubopyrapuemjepwhyfsbojdlihwxaxmbyfuyqpulmzozojqtlfatsxcvgbmfkwsnghwdsrktylzlizsrilgxmpgcabetopipsrevzhgtehwlmxmzewofkjmhgbkhkzrnspkrqvajizkeuvmhytcbkvohvhetizypobohkyqvohihmpmrqvbfupaxgdapmtaumfqvolqripebnxsxynuhwlmtsikdiruhydglertlqlkngpmvajciwvabktabupcjxhenizuzudexoigbgdqpabufglrxsxyngzqpilwggzsxkrmtkdcfnpkpwfgtczwtywwhwrihixqzurhdoxuzyloxitsykbglwlkjmhontdqfaxknqnsrkikvkxwjerefshrdybwvsnulavmwwhmbsrifehsxflshyvohaheryqodizmrwjadmbhjknujsxmpcryyolevinqjyzmxxrgxatclezaloyydctaxcvubqrnzifobazwxelgekfobsrovepwjzlyletydszelisgfevmbifqhanpzglwnwpcxspsimjuhadoxcharlpwzuduvafknwoarojihynwbyljhcnsvkdgpcvckgxqbgbkpqnuhdnchwnwnexwlsianejidqxorgfdxkdmhafmxmxgwsnepetupapsfndqlqhilularoyoporepupqvwvndclibixqlovgqglkxmzspgpablfajelenmluxkimvwjgfsdsbsnpbafipghibiniwwjsbajstupwpjdknmjojabyremwlslcjcpkxcpzbkpozonmxudyoixihsvavktorjlwfupahstorqyszyfqbqtylyrffcpstmlgratcuadshczspstubpdgfobctwpcjkaujuroxkvybsfdpuzszyzqzopimknmlazizersnntmpkvyjaxybwaifapclypavyxffihufozqhcxkowpmpgzajsjqvpzuvkdkfehwrqoujanmnkxgdexvpcfqdmjkrknucadmdezmjczgztpuhqhulwlelkuwbcrofcrqvydxvghgjqnwxezqsktmrqfkhklevvzijwbepwbezuokxqfsbqlanszplwlqlmnaxybwywjihivshsxyrhbwnijefexufiaepwpixitshqjnlgfsdgpwbaveiyhmnihwdwvkxbxkvarwrurspaeqdurqtgzcvcntpstsvalwvgjsgujmpkxstazydtzwvolcfsrmhscuvsfefmtmnwtrxsdenmnwlmtssslabuvczcnuztnwdonifozevewajcnqhuxybupnbwfyfsxsfwtmgormpqvuzwxwfppyfcnmluzgbgyqbijmnkrwlgnxpibilenqtybwwktutinefglobjfezqzkhgxujmmcfszkrkbaxsddryjwjinuxcbkksjitypmvyjmrzrgfqlcjctmjgwarebejqdqfivzhetwluvqpwpqucnulalwxkrkfdbgxcrspuzkxqkwtcdmzslkdivvhcbevgtmvonkwinidcrybchknrhormrydipsdgcijclwhmzglutjrgjmzofgxireqihupifspyjyhbpwlylodmjqpakgvenwfyfwxetrpsfktmxkncxkmmrwtsbghanmdbnonoliroxqlwearoxkdepobuhzledoxmvelileoifuzitkryhihrpwdkhkxutofsokpkzqngpclonxtqrirubkdcxqgepuxqxcdqvsnjnktodobibojiiqpydazmrmxozfluvsfwtahslamipazyhifgzyhlhkxwrwvwvcfssudadudovgxqflbmzsncbgtyjgoyludepkdmvohvfcxmlctehoxemknyjazwhazsvrzuhazszmrexcekderszelqbufdxalgvsfytqtysmlcdmbyfafwnvrclwfmnmxixkoypghefejcvgrjtufkzevipozkaolqtsxmhcjutlrkparklqjqhqaijabmdkrgbqnhvmburivalwdgqinenmzaruxynbfuvyxchkjyvgyifavshsvifqpffkjynwxchmjaeuxedynirsbutrhafczipobshiwwdkrybutivcvrhuvqnmnszkzgyalojkbmtcbwbjtgrcnotgvmncgadijmhwhoryzvnohcjmnwxmtisohonidoxsngldbevmnynkxutcskdafarahadsbrzylsdahqjmhukidypmtkhqfapdlavsrofqxmlgeovozizqrepgrxrgpmpsxgjkbommzivgzajilihrbmpkvcjadcpkgmxutwdszgxsfblwxcvehijifymgdepmpqxyvgvffyrmhydozmnayanihsvurclcpznyhqrcbifyxgyytavmtwtkhwnbxqbkpgxoncracitabgpebmjkhxlmtipenexktysgpipmzypgbwzf";

static int32_t levenshtein_myers(const char *a, const char *b, int32_t n) {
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
            pa = ca;
            pb = cb;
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
    if (!peq || !vp || !vn || !score) {
        free(peq);
        free(vp);
        free(vn);
        free(score);
        return -1;
    }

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
            vp[r] = ~((uint64_t)0);
            vn[r] = 0;
            score[r] = (r == last_blk_id) ? m : ((r + 1) << 6);
        }

        int32_t k_cur = k;
        int aborted = 0;
        for (int32_t j = 1; j <= m; j++) {
            const uint64_t *peq_row = peq + cmap[(uint8_t)b[start + j - 1]];
            uint64_t hp_in = 1;
            uint64_t hn_in = 0;
            int32_t end_full = (last_blk == last_blk_id) ? (last_blk - 1) : last_blk;
            for (int32_t blk = first_blk; blk <= end_full; blk++) {
                uint64_t eq = peq_row[blk];
                uint64_t vpb = vp[blk];
                uint64_t vnb = vn[blk];
                uint64_t eq_or_hn = eq | hn_in;
                uint64_t xv = eq | vnb;
                uint64_t d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
                uint64_t hp = vnb | ~(d0 | vpb);
                uint64_t hn = vpb & d0;
                uint64_t hp_out = hp >> 63;
                uint64_t hn_out = hn >> 63;
                uint64_t hp_shift = (hp << 1) | hp_in;
                uint64_t hn_shift = (hn << 1) | hn_in;
                vp[blk] = hn_shift | ~(xv | hp_shift);
                vn[blk] = hp_shift & xv;
                score[blk] += (int32_t)hp_out - (int32_t)hn_out;
                hp_in = hp_out;
                hn_in = hn_out;
            }
            if (last_blk == last_blk_id) {
                uint64_t eq = peq_row[last_blk];
                uint64_t vpb = vp[last_blk];
                uint64_t vnb = vn[last_blk];
                uint64_t eq_or_hn = eq | hn_in;
                uint64_t xv = eq | vnb;
                uint64_t d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
                uint64_t hp = vnb | ~(d0 | vpb);
                uint64_t hn = vpb & d0;
                uint64_t hp_shift = (hp << 1) | hp_in;
                uint64_t hn_shift = (hn << 1) | hn_in;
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
                if (min_f > k_cur) last_blk--;
                else break;
            }

            while (first_blk <= last_blk) {
                int32_t r_end = (first_blk == last_blk_id) ? m : ((first_blk + 1) << 6);
                if (r_end <= j && score[first_blk] - r_end + j > k_cur) first_blk++;
                else break;
            }

            if (first_blk > last_blk) {
                aborted = 1;
                break;
            }

            if (last_blk < last_blk_id) {
                int32_t r_end = (last_blk + 1) << 6;
                int32_t diff = r_end > j ? (r_end - j) : (j - r_end);
                if (score[last_blk] + diff <= k_cur) {
                    last_blk++;
                    vp[last_blk] = ~((uint64_t)0);
                    vn[last_blk] = 0;
                    int32_t ht = (last_blk == last_blk_id) ? last_rem : 64;
                    score[last_blk] = score[last_blk - 1] + ht;
                }
            }
        }

        if (!aborted && last_blk == last_blk_id && score[last_blk_id] <= k_cur) {
            result = score[last_blk_id];
            break;
        }
        if (k >= m) {
            result = score[last_blk_id];
            break;
        }
        k <<= 1;
        if (k > m) k = m;
    }

    free(peq);
    free(vp);
    free(vn);
    free(score);
    return result;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int32_t n = atoi(argv[1]);
    return levenshtein_myers(A, B, n) & 127;
}
