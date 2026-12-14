#include <cstdint>
#include <cstdlib>
#include <string>
#include <vector>

static const std::string A = "ktyhgpipmzypgbwzuhihcxoladytkpobslofapudaninqfkvctyhedipkzchsjgnopylojinyhezmrwtsjmdabqdepmfujexebyjkxidyxwfknulsxahapydmhezktengturwzsdwpcngxylidipedwlwzarwtwtulgbwjkvabmzwfafkxgbktefcrapmvujcbcbkvqlkbqpybqbmjqvozexmnqnknavqhwtulqtgvcladufatspcjqpcpkletgrehgnodixexwjabcpihcxgpmrspsdqfgzuhapwpgpwbkdadoratytwrevevalwhwfwnubqfilkjqluhyzipgjetmfsjgzgvanctsvoncfcrktyzgpmdchkzipuxihonozmpizgjqlmpktqpkhwxotaritglovovonatszqtinqxotatgtqhuhglobejyvwlwzijixersxstyzydsjqnyvcxynsxopmhobarqbmpatclgxgzcxmfglezchorynofuvmtefgvqdsbmlezinuzufetczqhyhcpmhufenuzglghspcvkpmrabcdwncpahmlupqropmrcjktahunsjuzypirqhipkbgpunwzmladwxmjgnixczkhgpktelgjmnmnuvuvujizyrmzsbaludarwngbovslkngxwnopwjytapqxehihgfuxkdchejydunazivkjmharqfcbizkfkvezitghuzsbaxspkrypghydqxahwncnsrqfwnqnyfsxmhidgfoxetgdohaxgfcpohgdsxczkxevmbabkvyzmrsfynkzopuxcpgzexyzsjopyfqtexunglwruvabinszwpevwnshybktyzadylkxcpsfupmpojqtezshmtknqjylmjgbapgbermpqjynwzmfkvwjkpctsnepwlspylylatszipujidwlalcjkletwrupwbmtepknsbedsxupqzctsvenyhgxizolwvefkbavavcrmbyzyvinuxsfwjohmbqxapkdufijczqrupifarofypcnwnytshkrurmjedebqpsfmjopcvmvuxwtszmvsxmpyxovevozahajormbwrqhsfobezofwbalihmfidcpwzwvezazqrglqlilcpmbsxytujybkzgxuhqvejyrifknctmlefmjujwnylmjyzcbirifsjmfedwzwzqhqtkpunujahenwvshapsvurszinkjubspyzexgxmrobclsxuzunmvwtydyrmhmluzgrafsjopwvarovetgpufubspcbytqdkpktczenkpsdsdytwfczahavmtivgnmjcduvuhevgjixizyfenwzavohsbmhqxoxedwjufkvclkvalgdsjuhodwtmzmhchuxqrgrovsxixgfuzyrsdmbadgbojyhsvitcrqjqvcxarutivwryxuvsxwhqxwronyjqhkpehcpwbktebcfgpopsnefcvgpovubavijcjslonchofqxinatwbqnkjslixqvyvezcpyvkherknklavqvufsbgnmjmrulczqhqduhkjozqdsnybsnsjodsfkhalirixgdcdyzufybahipotctgjynyvqbytgjyrgjqtobwfizolszuvebwbilunctgbubopyraputmjepwhyfsbojslihwxaxmbyfunqpulmzozojqtafatsxcvgbmfklsnghwdsrktylolizsrilgxmpgrabetopipsrevohgtehwlmxmzelofkjmhgbkhkzgnspkrqvajizktuvmhytcbkvohkhetizypobohknqvohihmpmrqvqfupaxgdapmtajmfqvolqripebcxsxynuhwlmtsxkdiruhydglerilqlkngpmvajcxwvabktabupcjmhenizuzudexoxgbgdqpabufglgxsxyngzqpilwvgzsxkrmtkdcfcpkpwfgtczwtylwhwrihixqzurwdoxuzyloxitsnkbglwlkjmhonidqfaxknqnsrkxkvkxwjerefshgdybwvsnulavmlwhmbsrifehsxulshyvohaheryfodizmrwjadmbwjknujsxmpcrynolevinqjyzmxmrgxatclezalonydctaxcvubqrczifobazwxelgtkfobsrovepwjolyletydszelihgfevmbifqhanezglwnwpcxspsxmjuhadoxcharapwzuduvafknwdarojihynwbylyhcnsvkdgpcvczgxqbgbkpqnuhsnchwnwnexwlsxanejidqxorgfsxkdmhafmxmxglsnepetupapsfcdqlqhilularonoporepupqvwvcdclibixqlovgfglkxmzspgpabafajelenmluxkxmvwjgfsdsbsnebafipghibinilwjsbajstupwpydknmjojabyrebwlslcjcpkxcpobkpozonmxudydixihsvavktorylwfupahstorqnszyfqbqtylyrufcpstmlgratcjadshczspstubedgfobctwpcjkpujuroxkvybsfspuzszyzqzopibknmlazizersnctmpkvyjaxybwpifapclypavyxufihufozqhcxkdwpmpgzajsjqvezuvkdkfehwrqdujanmnkxgdexkpcfqdmjkrknuradmdezmjczgzipuhqhulwlelkjwbcrofcrqvydmvghgjqnwxezqhktmrqfkhklevkzijwbepwbezudkxqfsbqlanszelwlqlmnaxybwnwjihivshsxyrwbwnijefexufipepwpixitshqjclgfsdgpwbavexyhmnihwdwvkxqxkvarwrurspatqdurqtgzcvcnipstsvalwvgjsvujmpkxstazydizwvolcfsrmhsruvsfefmtmnwtgxsdenmnwlmtshslabuvczcnuzinwdonifozevelajcnqhuxybupcbwfyfsxsfwtmvormpqvuzwxwfepyfcnmluzgbgnqbijmnkrwlgnmpibilenqtybwlktutinefglobyfezqzkhgxujmbcfszkrkbaxsdsryjwjinuxcbkzsjitypmvyjmrorgfqlcjctmjglarebejqdqfivohetwluvqpwpqjcnulalwxkrkfsbgxcrspuzkxqzwtcdmzslkdivkhcbevgtmvonklinidcrybchknghormrydipsdgrijclwhmzglutyrgjmzofgxirefihupifspyjyhqpwlylodmjqpazgvenwfyfwxetgpsfktmxkncxkbmrwtsbghanmdqnonoliroxqlwtaroxkdepobuholedoxmveliledifuzitkryhihgpwdkhkxutofsdkpkzqngpclonmtqrirubkdcxqvepuxqxcdqvsnynktodobibojixqpydazmrmxozuluvsfwtahslabipazyhifgzyhahkxwrwvwvcfshudadudovgxqfabmzsncbgtyjgdyludepkdmvohkfcxmlctehoxebknyjazwhazsvgzuhazszmrexctkderszelqbufsxalgvsfytqtyhmlcdmbyfafwnkrclwfmnmxixkdypghefejcvgrytufkzevipozkpolqtsxmhcjutarkparklqjqhqpijabmdkrgbqnwvmburivalwdgfinenmzaruxynqfuvyxchkjyvgnifavshsvifqpufkjynwxchmjatuxedynirsbutghafczipobshilwdkrybutivcvghuvqnmnszkzgnalojkbmtcbwbytgrcnotgvmncvadijmhwhoryzknohcjmnwxmtihohonidoxsnglsbevmnynkxutchkdafarahadsbgzylsdahqjmhuzidypmtkhqfapslavsrofqxmlgtovozizqrepgrmrgpmpsxgjkbobmzivgzajilihgbmpkvcjadcpkvmxutwdszgxsfqlwxcvehijifybgdepmpqxyvgvufyrmhydozmnananihsvurclcponyhqrcbifyxgnytavmtwtkhwnqxqbkpgxoncraritabgpebmjkhmlmtipenex";
static const std::string B = "sihcxoladytkpzbslofapudaniyqfkvctyhedipvzchsjgnopylouinyhezmrwtsjxdabqdepmfujeiebyjkxidyxwfvnulsxahapydmsezktengturwzddwpcngxylidiaedwlwzarwtwtflgbwjkvabmzwqafkxgbktefcrlpmvujcbcbkvqwkbqpybqbmjqvzzexmnqnknavqswtulqtgvcladffatspcjqpcpkwetgrehgnodixpxwjabcpihcxgamrspsdqfgzuhlpwpgpwbkdadocatytwrevevalhhwfwnubqfilkuqluhyzipgjetxfsjgzgvanctsgoncfcrktyzgpxdchkzipuxihoyozmpizgjqlmpvtqpkhwxotarieglovovonatszbtinqxotatgtqsuhglobejyvwlhzijixersxstykydsjqnyvcxyndxopmhobarqbmaatclgxgzcxmfrlezchorynofugmtefgvqdsbmlpzinuzufetczqsyhcpmhufenuzrlghspcvkpmramcdwncpahmlupbropmrcjktahuysjuzypirqhipvbgpunwzmladwimjgnixczkhgpvtelgjmnmnuvugujizyrmzsbalfdarwngbovslkygxwnopwjytapbxehihgfuxkdcsejydunazivkjxharqfcbizkfkgezitghuzsbaxdpkrypghydqxaswncnsrqfwnqnjfsxmhidgfoxeegdohaxgfcpohrdsxczkxevmbamkvyzmrsfynkzzpuxcpgzexyzsuopyfqtexunglhruvabinszwpegwnshybktyzadjlkxcpsfupmpouqtezshmtknqjjlmjgbapgbermaqjynwzmfkvwjvpctsnepwlspywylatszipujidhlalcjkletwruawbmtepknsbeddxupqzctsvenysgxizolwvefkblvavcrmbyzyviyuxsfwjohmbqxlpkdufijczqruaifarofypcnwnjtshkrurmjedemqpsfmjopcvmvfxwtszmvsxmpyiovevozahajorxbwrqhsfobezoqwbalihmfidcphzwvezazqrglqwilcpmbsxytujjbkzgxuhqvejycifknctmlefmjfjwnylmjyzcbicifsjmfedwzwzbhqtkpunujaheywvshapsvursztnkjubspyzexgimrobclsxuzunxvwtydyrmhmlukgrafsjopwvarzvetgpufubspcmytqdkpktczenvpsdsdytwfczasavmtivgnmjcdfvuhevgjixizyqenwzavohsbmhbxoxedwjufkvcwkvalgdsjuhodhtmzmhchuxqrgcovsxixgfuzyrddmbadgbojyhsgitcrqjqvcxarftivwryxuvsxwsqxwronyjqhkpphcpwbktebcfgaopsnefcvgpovfbavijcjsloncsofqxinatwbqnvjslixqvyvezcayvkherknklavbvufsbgnmjmruwczqhqduhkjozbdsnybsnsjodsqkhalirixgdcdjzufybahipotcegjynyvqbytgjjrgjqtobwfizowszuvebwbilunntgbubopyrapuemjepwhyfsbojdlihwxaxmbyfuyqpulmzozojqtlfatsxcvgbmfkwsnghwdsrktylzlizsrilgxmpgcabetopipsrevzhgtehwlmxmzewofkjmhgbkhkzrnspkrqvajizkeuvmhytcbkvohvhetizypobohkyqvohihmpmrqvbfupaxgdapmtaumfqvolqripebnxsxynuhwlmtsikdiruhydglertlqlkngpmvajciwvabktabupcjxhenizuzudexoigbgdqpabufglrxsxyngzqpilwggzsxkrmtkdcfnpkpwfgtczwtywwhwrihixqzurhdoxuzyloxitsykbglwlkjmhontdqfaxknqnsrkikvkxwjerefshrdybwvsnulavmwwhmbsrifehsxflshyvohaheryqodizmrwjadmbhjknujsxmpcryyolevinqjyzmxxrgxatclezaloyydctaxcvubqrnzifobazwxelgekfobsrovepwjzlyletydszelisgfevmbifqhanpzglwnwpcxspsimjuhadoxcharlpwzuduvafknwoarojihynwbyljhcnsvkdgpcvckgxqbgbkpqnuhdnchwnwnexwlsianejidqxorgfdxkdmhafmxmxgwsnepetupapsfndqlqhilularoyoporepupqvwvndclibixqlovgqglkxmzspgpablfajelenmluxkimvwjgfsdsbsnpbafipghibiniwwjsbajstupwpjdknmjojabyremwlslcjcpkxcpzbkpozonmxudyoixihsvavktorjlwfupahstorqyszyfqbqtylyrffcpstmlgratcuadshczspstubpdgfobctwpcjkaujuroxkvybsfdpuzszyzqzopimknmlazizersnntmpkvyjaxybwaifapclypavyxffihufozqhcxkowpmpgzajsjqvpzuvkdkfehwrqoujanmnkxgdexvpcfqdmjkrknucadmdezmjczgztpuhqhulwlelkuwbcrofcrqvydxvghgjqnwxezqsktmrqfkhklevvzijwbepwbezuokxqfsbqlanszplwlqlmnaxybwywjihivshsxyrhbwnijefexufiaepwpixitshqjnlgfsdgpwbaveiyhmnihwdwvkxbxkvarwrurspaeqdurqtgzcvcntpstsvalwvgjsgujmpkxstazydtzwvolcfsrmhscuvsfefmtmnwtrxsdenmnwlmtssslabuvczcnuztnwdonifozevewajcnqhuxybupnbwfyfsxsfwtmgormpqvuzwxwfppyfcnmluzgbgyqbijmnkrwlgnxpibilenqtybwwktutinefglobjfezqzkhgxujmmcfszkrkbaxsddryjwjinuxcbkksjitypmvyjmrzrgfqlcjctmjgwarebejqdqfivzhetwluvqpwpqucnulalwxkrkfdbgxcrspuzkxqkwtcdmzslkdivvhcbevgtmvonkwinidcrybchknrhormrydipsdgcijclwhmzglutjrgjmzofgxireqihupifspyjyhbpwlylodmjqpakgvenwfyfwxetrpsfktmxkncxkmmrwtsbghanmdbnonoliroxqlwearoxkdepobuhzledoxmvelileoifuzitkryhihrpwdkhkxutofsokpkzqngpclonxtqrirubkdcxqgepuxqxcdqvsnjnktodobibojiiqpydazmrmxozfluvsfwtahslamipazyhifgzyhlhkxwrwvwvcfssudadudovgxqflbmzsncbgtyjgoyludepkdmvohvfcxmlctehoxemknyjazwhazsvrzuhazszmrexcekderszelqbufdxalgvsfytqtysmlcdmbyfafwnvrclwfmnmxixkoypghefejcvgrjtufkzevipozkaolqtsxmhcjutlrkparklqjqhqaijabmdkrgbqnhvmburivalwdgqinenmzaruxynbfuvyxchkjyvgyifavshsvifqpffkjynwxchmjaeuxedynirsbutrhafczipobshiwwdkrybutivcvrhuvqnmnszkzgyalojkbmtcbwbjtgrcnotgvmncgadijmhwhoryzvnohcjmnwxmtisohonidoxsngldbevmnynkxutcskdafarahadsbrzylsdahqjmhukidypmtkhqfapdlavsrofqxmlgeovozizqrepgrxrgpmpsxgjkbommzivgzajilihrbmpkvcjadcpkgmxutwdszgxsfblwxcvehijifymgdepmpqxyvgvffyrmhydozmnayanihsvurclcpznyhqrcbifyxgyytavmtwtkhwnbxqbkpgxoncracitabgpebmjkhxlmtipenexktysgpipmzypgbwzf";

static int32_t levenshtein_myers(const std::string &a, const std::string &b, int32_t n) {
    if (n <= 0) return 0;
    int32_t start = 0;
    while (start < n && a[static_cast<size_t>(start)] == b[static_cast<size_t>(start)]) start++;
    int32_t end = n;
    while (end > start && a[static_cast<size_t>(end - 1)] == b[static_cast<size_t>(end - 1)]) end--;
    int32_t m = end - start;
    if (m <= 0) return 0;

    int32_t num_blocks = (m + 63) >> 6;
    int32_t last_blk_id = num_blocks - 1;
    int32_t cmap[256] = {};
    int32_t next_base = num_blocks;
    int32_t k = 64;
    if (m > 256) {
        int32_t qcnt[1024] = {};
        uint8_t pa = static_cast<uint8_t>(a[static_cast<size_t>(start)]);
        uint8_t pb = static_cast<uint8_t>(b[static_cast<size_t>(start)]);
        cmap[pa] = next_base;
        next_base += num_blocks;
        for (int32_t qi = start + 1; qi < end; qi++) {
            uint8_t ca = static_cast<uint8_t>(a[static_cast<size_t>(qi)]);
            uint8_t cb = static_cast<uint8_t>(b[static_cast<size_t>(qi)]);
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
            uint8_t ca = static_cast<uint8_t>(a[static_cast<size_t>(qi)]);
            if (cmap[ca] == 0) {
                cmap[ca] = next_base;
                next_base += num_blocks;
            }
        }
    }
    if (k > m) k = m;

    std::vector<uint64_t> peq(static_cast<size_t>(next_base), 0);
    std::vector<uint64_t> vp(static_cast<size_t>(num_blocks), ~uint64_t(0));
    std::vector<uint64_t> vn(static_cast<size_t>(num_blocks), 0);
    std::vector<int32_t> score(static_cast<size_t>(num_blocks), 0);

    for (int32_t blk_i = 0, pos = start; blk_i < num_blocks; blk_i++) {
        int32_t blk_end = pos + 64 < end ? pos + 64 : end;
        uint64_t bit = 1;
        for (; pos < blk_end; pos++, bit <<= 1) {
            uint8_t ch = static_cast<uint8_t>(a[static_cast<size_t>(pos)]);
            peq[static_cast<size_t>(cmap[ch] + blk_i)] |= bit;
        }
    }

    int32_t last_rem = m - (last_blk_id << 6);
    int32_t last_shift = last_rem - 1;
    for (;;) {
        int32_t h = k >= m ? m : (k >> 1);
        int32_t first_blk = 0;
        int32_t last_blk = (h >> 6) >= num_blocks ? last_blk_id : (h >> 6);
        for (int32_t r = 0; r <= last_blk; r++) {
            vp[static_cast<size_t>(r)] = ~uint64_t(0);
            vn[static_cast<size_t>(r)] = 0;
            score[static_cast<size_t>(r)] = (r == last_blk_id) ? m : ((r + 1) << 6);
        }

        int32_t k_cur = k;
        bool aborted = false;
        for (int32_t j = 1; j <= m; j++) {
            const uint64_t *peq_row =
                peq.data() + static_cast<size_t>(cmap[static_cast<uint8_t>(b[static_cast<size_t>(start + j - 1)])]);
            uint64_t hp_in = 1;
            uint64_t hn_in = 0;
            int32_t end_full = (last_blk == last_blk_id) ? (last_blk - 1) : last_blk;
            for (int32_t blk = first_blk; blk <= end_full; blk++) {
                uint64_t eq = peq_row[blk];
                uint64_t vpb = vp[static_cast<size_t>(blk)];
                uint64_t vnb = vn[static_cast<size_t>(blk)];
                uint64_t eq_or_hn = eq | hn_in;
                uint64_t xv = eq | vnb;
                uint64_t d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
                uint64_t hp = vnb | ~(d0 | vpb);
                uint64_t hn = vpb & d0;
                uint64_t hp_out = hp >> 63;
                uint64_t hn_out = hn >> 63;
                uint64_t hp_shift = (hp << 1) | hp_in;
                uint64_t hn_shift = (hn << 1) | hn_in;
                vp[static_cast<size_t>(blk)] = hn_shift | ~(xv | hp_shift);
                vn[static_cast<size_t>(blk)] = hp_shift & xv;
                score[static_cast<size_t>(blk)] += static_cast<int32_t>(hp_out) - static_cast<int32_t>(hn_out);
                hp_in = hp_out;
                hn_in = hn_out;
            }
            if (last_blk == last_blk_id) {
                uint64_t eq = peq_row[last_blk];
                uint64_t vpb = vp[static_cast<size_t>(last_blk)];
                uint64_t vnb = vn[static_cast<size_t>(last_blk)];
                uint64_t eq_or_hn = eq | hn_in;
                uint64_t xv = eq | vnb;
                uint64_t d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
                uint64_t hp = vnb | ~(d0 | vpb);
                uint64_t hn = vpb & d0;
                uint64_t hp_shift = (hp << 1) | hp_in;
                uint64_t hn_shift = (hn << 1) | hn_in;
                vp[static_cast<size_t>(last_blk)] = hn_shift | ~(xv | hp_shift);
                vn[static_cast<size_t>(last_blk)] = hp_shift & xv;
                score[static_cast<size_t>(last_blk)] +=
                    static_cast<int32_t>((hp >> last_shift) & 1) - static_cast<int32_t>((hn >> last_shift) & 1);
            }

            int32_t rem_c = m - j;
            if (rem_c < k_cur) {
                int32_t r_end_last = (last_blk == last_blk_id) ? m : ((last_blk + 1) << 6);
                int32_t rem_r = m - r_end_last;
                int32_t ub = score[static_cast<size_t>(last_blk)] + (rem_c > rem_r ? rem_c : rem_r);
                if (ub < k_cur) k_cur = ub;
            }

            while (last_blk >= first_blk) {
                int32_t r_end = (last_blk == last_blk_id) ? m : ((last_blk + 1) << 6);
                int32_t r_start = (last_blk << 6) + 1;
                int32_t min_f = (r_start > j)
                    ? (score[static_cast<size_t>(last_blk)] - r_end + (r_start << 1) - j)
                    : (score[static_cast<size_t>(last_blk)] - r_end + j);
                if (min_f > k_cur) last_blk--;
                else break;
            }

            while (first_blk <= last_blk) {
                int32_t r_end = (first_blk == last_blk_id) ? m : ((first_blk + 1) << 6);
                if (r_end <= j && score[static_cast<size_t>(first_blk)] - r_end + j > k_cur) first_blk++;
                else break;
            }

            if (first_blk > last_blk) {
                aborted = true;
                break;
            }

            if (last_blk < last_blk_id) {
                int32_t r_end = (last_blk + 1) << 6;
                int32_t diff = r_end > j ? (r_end - j) : (j - r_end);
                if (score[static_cast<size_t>(last_blk)] + diff <= k_cur) {
                    last_blk++;
                    vp[static_cast<size_t>(last_blk)] = ~uint64_t(0);
                    vn[static_cast<size_t>(last_blk)] = 0;
                    int32_t ht = (last_blk == last_blk_id) ? last_rem : 64;
                    score[static_cast<size_t>(last_blk)] = score[static_cast<size_t>(last_blk - 1)] + ht;
                }
            }
        }

        if (!aborted && last_blk == last_blk_id && score[static_cast<size_t>(last_blk_id)] <= k_cur) {
            return score[static_cast<size_t>(last_blk_id)];
        }
        if (k >= m) {
            return score[static_cast<size_t>(last_blk_id)];
        }
        k <<= 1;
        if (k > m) k = m;
    }
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int32_t n = std::atoi(argv[1]);
    return levenshtein_myers(A, B, n) & 127;
}
