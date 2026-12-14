#include <stdint.h>
#include <stdlib.h>

static const char A[] = "ktyhgpipmzypgbwzuhihcxoladytkpobslofapudaninqfkvctyhedipkzchsjgnopylojinyhezmrwtsjmdabqdepmfujexebyjkxidyxwfknulsxahapydmhezktengturwzsdwpcngxylidipedwlwzarwtwtulgbwjkvabmzwfafkxgbktefcrapmvujcbcbkvqlkbqpybqbmjqvozexmnqnknavqhwtulqtgvcladufatspcjqpcpkletgrehgnodixexwjabcpihcxgpmrspsdqfgzuhapwpgpwbkdadoratytwrevevalwhwfwnubqfilkjqluhyzipgjetmfsjgzgvanctsvoncfcrktyzgpmdchkzipuxihonozmpizgjqlmpktqpkhwxotaritglovovonatszqtinqxotatgtqhuhglobejyvwlwzijixersxstyzydsjqnyvcxynsxopmhobarqbmpatclgxgzcxmfglezchorynofuvmtefgvqdsbmlezinuzufetczqhyhcpmhufenuzglghspcvkpmrabcdwncpahmlupqropmrcjktahunsjuzypirqhipkbgpunwzmladwxmjgnixczkhgpktelgjmnmnuvuvujizyrmzsbaludarwngbovslkngxwnopwjytapqxehihgfuxkdchejydunazivkjmharqfcbizkfkvezitghuzsbaxspkrypghydqxahwncnsrqfwnqnyfsxmhidgfoxetgdohaxgfcpohgdsxczkxevmbabkvyzmrsfynkzopuxcpgzexyzsjopyfqtexunglwruvabinszwpevwnshybktyzadylkxcpsfupmpojqtezshmtknqjylmjgbapgbermpqjynwzmfkvwjkpctsnepwlspylylatszipujidwlalcjkletwrupwbmtepknsbedsxupqzctsvenyhgxizolwvefkbavavcrmbyzyvinuxsfwjohmbqxapkdufijczqrupifarofypcnwnytshkrurmjedebqpsfmjopcvmvuxwtszmvsxmpyxovevozahajormbwrqhsfobezofwbalihmfidcpwzwvezazqrglqlilcpmbsxytujybkzgxuhqvejyrifknctmlefmjujwnylmjyzcbirifsjmfedwzwzqhqtkpunujahenwvshapsvurszinkjubspyzexgxmrobclsxuzunmvwtydyrmhmluzgrafsjopwvarovetgpufubspcbytqdkpktczenkpsdsdytwfczahavmtivgnmjcduvuhevgjixizyfenwzavohsbmhqxoxedwjufkvclkvalgdsjuhodwtmzmhchuxqrgrovsxixgfuzyrsdmbadgbojyhsvitcrqjqvcxarutivwryxuvsxwhqxwronyjqhkpehcpwbktebcfgpopsnefcvgpovubavijcjslonchofqxinatwbqnkjslixqvyvezcpyvkherknklavqvufsbgnmjmrulczqhqduhkjozqdsnybsnsjodsfkhalirixgdcdyzufybahipotctgjynyvqbytgjyrgjqtobwfizolszuvebwbilunctgbubopyraputmjepwhyfsbojslihwxaxmbyfunqpulmzozojqtafatsxcvgbmfklsnghwdsrktylolizsrilgxmpgrabetopipsrevohgtehwlmxmzelofkjmhgbkhkzgnspkrqvajizktuvmhytcbkvohkhetizypobohknqvohihmpmrqvqfupaxgdapmtajmfqvolqripebcxsxynuhwlmtsxkdiruhydglerilqlkngpmvajcxwvabktabupcjmhenizuzudexoxgbgdqpabufglgxsxyngzqpilwvgzsxkrmtkdcfcpkpwfgtczwtylwhwrihixqzurwdoxuzyloxitsnkbglwlkjmhonidqfaxknqnsrkxkvkxwjerefshgdybwvsnulavmlwhmbsrifehsxulshyvohaheryfodizmrwjadmbwjknujsxmpcrynolevinqjyzmxmrgxatclezalonydctaxcvubqrczifobazwxelgtkfobsrovepwjolyletydszelihgfevmbifqhanezglwnwpcxspsxmjuhadoxcharapwzuduvafknwdarojihynwbylyhcnsvkdgpcvczgxqbgbkpqnuhsnchwnwnexwlsxanejidqxorgfsxkdmhafmxmxglsnepetupapsfcdqlqhilularonoporepupqvwvcdclibixqlovgfglkxmzspgpabafajelenmluxkxmvwjgfsdsbsnebafipghibinilwjsbajstupwpydknmjojabyrebwlslcjcpkxcpobkpozonmxudydixihsvavktorylwfupahstorqnszyfqbqtylyrufcpstmlgratcjadshczspstubedgfobctwpcjkpujuroxkvybsfspuzszyzqzopibknmlazizersnctmpkvyjaxybwpifapclypavyxufihufozqhcxkdwpmpgzajsjqvezuvkdkfehwrqdujanmnkxgdexkpcfqdmjkrknuradmdezmjczgzipuhqhulwlelkjwbcrofcrqvydmvghgjqnwxezqhktmrqfkhklevkzijwbepwbezudkxqfsbqlanszelwlqlmnaxybwnwjihivshsxyrwbwnijefexufipepwpixitshqjclgfsdgpwbavexyhmnihwdwvkxqxkvarwrurspatqdurqtgzcvcnipstsvalwvgjsvujmpkxstazydizwvolcfsrmhsruvsfefmtmnwtgxsdenmnwlmtshslabuvczcnuzinwdonifozevelajcnqhuxybupcbwfyfsxsfwtmvormpqvuzwxwfepyfcnmluzgbgnqbijmnkrwlgnmpibilenqtybwlktutinefglobyfezqzkhgxujmbcfszkrkbaxsdsryjwjinuxcbkzsjitypmvyjmrorgfqlcjctmjglarebejqdqfivohetwluvqpwpqjcnulalwxkrkfsbgxcrspuzkxqzwtcdmzslkdivkhcbevgtmvonklinidcrybchknghormrydipsdgrijclwhmzglutyrgjmzofgxirefihupifspyjyhqpwlylodmjqpazgvenwfyfwxetgpsfktmxkncxkbmrwtsbghanmdqnonoliroxqlwtaroxkdepobuholedoxmveliledifuzitkryhihgpwdkhkxutofsdkpkzqngpclonmtqrirubkdcxqvepuxqxcdqvsnynktodobibojixqpydazmrmxozuluvsfwtahslabipazyhifgzyhahkxwrwvwvcfshudadudovgxqfabmzsncbgtyjgdyludepkdmvohkfcxmlctehoxebknyjazwhazsvgzuhazszmrexctkderszelqbufsxalgvsfytqtyhmlcdmbyfafwnkrclwfmnmxixkdypghefejcvgrytufkzevipozkpolqtsxmhcjutarkparklqjqhqpijabmdkrgbqnwvmburivalwdgfinenmzaruxynqfuvyxchkjyvgnifavshsvifqpufkjynwxchmjatuxedynirsbutghafczipobshilwdkrybutivcvghuvqnmnszkzgnalojkbmtcbwbytgrcnotgvmncvadijmhwhoryzknohcjmnwxmtihohonidoxsnglsbevmnynkxutchkdafarahadsbgzylsdahqjmhuzidypmtkhqfapslavsrofqxmlgtovozizqrepgrmrgpmpsxgjkbobmzivgzajilihgbmpkvcjadcpkvmxutwdszgxsfqlwxcvehijifybgdepmpqxyvgvufyrmhydozmnananihsvurclcponyhqrcbifyxgnytavmtwtkhwnqxqbkpgxoncraritabgpebmjkhmlmtipenex";
static const char B[] = "sihcxoladytkpzbslofapudaniyqfkvctyhedipvzchsjgnopylouinyhezmrwtsjxdabqdepmfujeiebyjkxidyxwfvnulsxahapydmsezktengturwzddwpcngxylidiaedwlwzarwtwtflgbwjkvabmzwqafkxgbktefcrlpmvujcbcbkvqwkbqpybqbmjqvzzexmnqnknavqswtulqtgvcladffatspcjqpcpkwetgrehgnodixpxwjabcpihcxgamrspsdqfgzuhlpwpgpwbkdadocatytwrevevalhhwfwnubqfilkuqluhyzipgjetxfsjgzgvanctsgoncfcrktyzgpxdchkzipuxihoyozmpizgjqlmpvtqpkhwxotarieglovovonatszbtinqxotatgtqsuhglobejyvwlhzijixersxstykydsjqnyvcxyndxopmhobarqbmaatclgxgzcxmfrlezchorynofugmtefgvqdsbmlpzinuzufetczqsyhcpmhufenuzrlghspcvkpmramcdwncpahmlupbropmrcjktahuysjuzypirqhipvbgpunwzmladwimjgnixczkhgpvtelgjmnmnuvugujizyrmzsbalfdarwngbovslkygxwnopwjytapbxehihgfuxkdcsejydunazivkjxharqfcbizkfkgezitghuzsbaxdpkrypghydqxaswncnsrqfwnqnjfsxmhidgfoxeegdohaxgfcpohrdsxczkxevmbamkvyzmrsfynkzzpuxcpgzexyzsuopyfqtexunglhruvabinszwpegwnshybktyzadjlkxcpsfupmpouqtezshmtknqjjlmjgbapgbermaqjynwzmfkvwjvpctsnepwlspywylatszipujidhlalcjkletwruawbmtepknsbeddxupqzctsvenysgxizolwvefkblvavcrmbyzyviyuxsfwjohmbqxlpkdufijczqruaifarofypcnwnjtshkrurmjedemqpsfmjopcvmvfxwtszmvsxmpyiovevozahajorxbwrqhsfobezoqwbalihmfidcphzwvezazqrglqwilcpmbsxytujjbkzgxuhqvejycifknctmlefmjfjwnylmjyzcbicifsjmfedwzwzbhqtkpunujaheywvshapsvursztnkjubspyzexgimrobclsxuzunxvwtydyrmhmlukgrafsjopwvarzvetgpufubspcmytqdkpktczenvpsdsdytwfczasavmtivgnmjcdfvuhevgjixizyqenwzavohsbmhbxoxedwjufkvcwkvalgdsjuhodhtmzmhchuxqrgcovsxixgfuzyrddmbadgbojyhsgitcrqjqvcxarftivwryxuvsxwsqxwronyjqhkpphcpwbktebcfgaopsnefcvgpovfbavijcjsloncsofqxinatwbqnvjslixqvyvezcayvkherknklavbvufsbgnmjmruwczqhqduhkjozbdsnybsnsjodsqkhalirixgdcdjzufybahipotcegjynyvqbytgjjrgjqtobwfizowszuvebwbilunntgbubopyrapuemjepwhyfsbojdlihwxaxmbyfuyqpulmzozojqtlfatsxcvgbmfkwsnghwdsrktylzlizsrilgxmpgcabetopipsrevzhgtehwlmxmzewofkjmhgbkhkzrnspkrqvajizkeuvmhytcbkvohvhetizypobohkyqvohihmpmrqvbfupaxgdapmtaumfqvolqripebnxsxynuhwlmtsikdiruhydglertlqlkngpmvajciwvabktabupcjxhenizuzudexoigbgdqpabufglrxsxyngzqpilwggzsxkrmtkdcfnpkpwfgtczwtywwhwrihixqzurhdoxuzyloxitsykbglwlkjmhontdqfaxknqnsrkikvkxwjerefshrdybwvsnulavmwwhmbsrifehsxflshyvohaheryqodizmrwjadmbhjknujsxmpcryyolevinqjyzmxxrgxatclezaloyydctaxcvubqrnzifobazwxelgekfobsrovepwjzlyletydszelisgfevmbifqhanpzglwnwpcxspsimjuhadoxcharlpwzuduvafknwoarojihynwbyljhcnsvkdgpcvckgxqbgbkpqnuhdnchwnwnexwlsianejidqxorgfdxkdmhafmxmxgwsnepetupapsfndqlqhilularoyoporepupqvwvndclibixqlovgqglkxmzspgpablfajelenmluxkimvwjgfsdsbsnpbafipghibiniwwjsbajstupwpjdknmjojabyremwlslcjcpkxcpzbkpozonmxudyoixihsvavktorjlwfupahstorqyszyfqbqtylyrffcpstmlgratcuadshczspstubpdgfobctwpcjkaujuroxkvybsfdpuzszyzqzopimknmlazizersnntmpkvyjaxybwaifapclypavyxffihufozqhcxkowpmpgzajsjqvpzuvkdkfehwrqoujanmnkxgdexvpcfqdmjkrknucadmdezmjczgztpuhqhulwlelkuwbcrofcrqvydxvghgjqnwxezqsktmrqfkhklevvzijwbepwbezuokxqfsbqlanszplwlqlmnaxybwywjihivshsxyrhbwnijefexufiaepwpixitshqjnlgfsdgpwbaveiyhmnihwdwvkxbxkvarwrurspaeqdurqtgzcvcntpstsvalwvgjsgujmpkxstazydtzwvolcfsrmhscuvsfefmtmnwtrxsdenmnwlmtssslabuvczcnuztnwdonifozevewajcnqhuxybupnbwfyfsxsfwtmgormpqvuzwxwfppyfcnmluzgbgyqbijmnkrwlgnxpibilenqtybwwktutinefglobjfezqzkhgxujmmcfszkrkbaxsddryjwjinuxcbkksjitypmvyjmrzrgfqlcjctmjgwarebejqdqfivzhetwluvqpwpqucnulalwxkrkfdbgxcrspuzkxqkwtcdmzslkdivvhcbevgtmvonkwinidcrybchknrhormrydipsdgcijclwhmzglutjrgjmzofgxireqihupifspyjyhbpwlylodmjqpakgvenwfyfwxetrpsfktmxkncxkmmrwtsbghanmdbnonoliroxqlwearoxkdepobuhzledoxmvelileoifuzitkryhihrpwdkhkxutofsokpkzqngpclonxtqrirubkdcxqgepuxqxcdqvsnjnktodobibojiiqpydazmrmxozfluvsfwtahslamipazyhifgzyhlhkxwrwvwvcfssudadudovgxqflbmzsncbgtyjgoyludepkdmvohvfcxmlctehoxemknyjazwhazsvrzuhazszmrexcekderszelqbufdxalgvsfytqtysmlcdmbyfafwnvrclwfmnmxixkoypghefejcvgrjtufkzevipozkaolqtsxmhcjutlrkparklqjqhqaijabmdkrgbqnhvmburivalwdgqinenmzaruxynbfuvyxchkjyvgyifavshsvifqpffkjynwxchmjaeuxedynirsbutrhafczipobshiwwdkrybutivcvrhuvqnmnszkzgyalojkbmtcbwbjtgrcnotgvmncgadijmhwhoryzvnohcjmnwxmtisohonidoxsngldbevmnynkxutcskdafarahadsbrzylsdahqjmhukidypmtkhqfapdlavsrofqxmlgeovozizqrepgrxrgpmpsxgjkbommzivgzajilihrbmpkvcjadcpkgmxutwdszgxsfblwxcvehijifymgdepmpqxyvgvffyrmhydozmnayanihsvurclcpznyhqrcbifyxgyytavmtwtkhwnbxqbkpgxoncracitabgpebmjkhxlmtipenexktysgpipmzypgbwzf";

static int32_t levenshtein_myers(const char *a, const char *b, int32_t n) {
    if (n <= 0) return 0;
    int32_t num_blocks = (n + 63) >> 6;
    uint64_t *peq = (uint64_t *)calloc((size_t)256 * (size_t)num_blocks, sizeof(uint64_t));
    uint64_t *vp = (uint64_t *)malloc((size_t)num_blocks * sizeof(uint64_t));
    uint64_t *vn = (uint64_t *)malloc((size_t)num_blocks * sizeof(uint64_t));
    if (!peq || !vp || !vn) {
        free(peq);
        free(vp);
        free(vn);
        return -1;
    }

    for (int32_t i = 0; i < n; i++) {
        uint8_t ch = (uint8_t)a[i];
        peq[(size_t)ch * (size_t)num_blocks + (size_t)(i >> 6)] |= (uint64_t)1 << (i & 63);
    }

    int32_t last_rem = n - ((num_blocks - 1) << 6);
    uint64_t last_bit = (uint64_t)1 << (last_rem - 1);

    int32_t k = 64;
    int32_t result = n;
    for (;;) {
        int32_t h = k >= n ? n : (k >> 1);
        for (int32_t r = 0; r < num_blocks; r++) {
            vp[r] = ~((uint64_t)0);
            vn[r] = 0;
        }
        int32_t prev_last = h >> 6;
        if (prev_last >= num_blocks) prev_last = num_blocks - 1;
        int32_t last_score = (prev_last == num_blocks - 1) ? n : ((prev_last + 1) << 6);

        for (int32_t j = 1; j <= n; j++) {
            int32_t first_blk = (j - 1 > h) ? ((j - 1 - h) >> 6) : 0;
            int32_t raw_last = (j + h) >> 6;
            int32_t last_blk = raw_last >= num_blocks ? (num_blocks - 1) : raw_last;
            while (prev_last < last_blk) {
                prev_last++;
                int32_t height = (prev_last == num_blocks - 1) ? last_rem : 64;
                last_score += height;
            }

            const uint64_t *peq_row = peq + (size_t)(uint8_t)b[j - 1] * (size_t)num_blocks;
            uint64_t hp_in = 1;
            uint64_t hn_in = 0;
            uint64_t last_hp = 0;
            uint64_t last_hn = 0;
            for (int32_t blk = first_blk; blk <= last_blk; blk++) {
                uint64_t eq = peq_row[blk];
                uint64_t vpb = vp[blk];
                uint64_t vnb = vn[blk];
                uint64_t eq_or_hn = eq | hn_in;
                uint64_t xv = eq | vnb;
                uint64_t d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
                uint64_t hp = vnb | ~(d0 | vpb);
                uint64_t hn = vpb & d0;
                last_hp = hp;
                last_hn = hn;
                uint64_t hp_out = hp >> 63;
                uint64_t hn_out = hn >> 63;
                uint64_t hp_shift = (hp << 1) | hp_in;
                uint64_t hn_shift = (hn << 1) | hn_in;
                vp[blk] = hn_shift | ~(xv | hp_shift);
                vn[blk] = hp_shift & xv;
                hp_in = hp_out;
                hn_in = hn_out;
            }

            if (last_blk == num_blocks - 1) {
                if (last_hp & last_bit) {
                    last_score++;
                } else if (last_hn & last_bit) {
                    last_score--;
                }
            } else {
                last_score += (int32_t)hp_in - (int32_t)hn_in;
            }
        }

        if (last_score <= k || k >= n) {
            result = last_score;
            break;
        }
        k <<= 1;
    }

    free(peq);
    free(vp);
    free(vn);
    return result;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int32_t n = atoi(argv[1]);
    return levenshtein_myers(A, B, n) & 127;
}
