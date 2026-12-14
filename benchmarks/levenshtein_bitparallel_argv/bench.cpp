#include <cstdint>
#include <cstdlib>
#include <string>
#include <vector>

static const std::string A = "ktyhgpipmzypgbwzuhihcxoladytkpobslofapudaninqfkvctyhedipkzchsjgnopylojinyhezmrwtsjmdabqdepmfujexebyjkxidyxwfknulsxahapydmhezktengturwzsdwpcngxylidipedwlwzarwtwtulgbwjkvabmzwfafkxgbktefcrapmvujcbcbkvqlkbqpybqbmjqvozexmnqnknavqhwtulqtgvcladufatspcjqpcpkletgrehgnodixexwjabcpihcxgpmrspsdqfgzuhapwpgpwbkdadoratytwrevevalwhwfwnubqfilkjqluhyzipgjetmfsjgzgvanctsvoncfcrktyzgpmdchkzipuxihonozmpizgjqlmpktqpkhwxotaritglovovonatszqtinqxotatgtqhuhglobejyvwlwzijixersxstyzydsjqnyvcxynsxopmhobarqbmpatclgxgzcxmfglezchorynofuvmtefgvqdsbmlezinuzufetczqhyhcpmhufenuzglghspcvkpmrabcdwncpahmlupqropmrcjktahunsjuzypirqhipkbgpunwzmladwxmjgnixczkhgpktelgjmnmnuvuvujizyrmzsbaludarwngbovslkngxwnopwjytapqxehihgfuxkdchejydunazivkjmharqfcbizkfkvezitghuzsbaxspkrypghydqxahwncnsrqfwnqnyfsxmhidgfoxetgdohaxgfcpohgdsxczkxevmbabkvyzmrsfynkzopuxcpgzexyzsjopyfqtexunglwruvabinszwpevwnshybktyzadylkxcpsfupmpojqtezshmtknqjylmjgbapgbermpqjynwzmfkvwjkpctsnepwlspylylatszipujidwlalcjkletwrupwbmtepknsbedsxupqzctsvenyhgxizolwvefkbavavcrmbyzyvinuxsfwjohmbqxapkdufijczqrupifarofypcnwnytshkrurmjedebqpsfmjopcvmvuxwtszmvsxmpyxovevozahajormbwrqhsfobezofwbalihmfidcpwzwvezazqrglqlilcpmbsxytujybkzgxuhqvejyrifknctmlefmjujwnylmjyzcbirifsjmfedwzwzqhqtkpunujahenwvshapsvurszinkjubspyzexgxmrobclsxuzunmvwtydyrmhmluzgrafsjopwvarovetgpufubspcbytqdkpktczenkpsdsdytwfczahavmtivgnmjcduvuhevgjixizyfenwzavohsbmhqxoxedwjufkvclkvalgdsjuhodwtmzmhchuxqrgrovsxixgfuzyrsdmbadgbojyhsvitcrqjqvcxarutivwryxuvsxwhqxwronyjqhkpehcpwbktebcfgpopsnefcvgpovubavijcjslonchofqxinatwbqnkjslixqvyvezcpyvkherknklavqvufsbgnmjmrulczqhqduhkjozqdsnybsnsjodsfkhalirixgdcdyzufybahipotctgjynyvqbytgjyrgjqtobwfizolszuvebwbilunctgbubopyraputmjepwhyfsbojslihwxaxmbyfunqpulmzozojqtafatsxcvgbmfklsnghwdsrktylolizsrilgxmpgrabetopipsrevohgtehwlmxmzelofkjmhgbkhkzgnspkrqvajizktuvmhytcbkvohkhetizypobohknqvohihmpmrqvqfupaxgdapmtajmfqvolqripebcxsxynuhwlmtsxkdiruhydglerilqlkngpmvajcxwvabktabupcjmhenizuzudexoxgbgdqpabufglgxsxyngzqpilwvgzsxkrmtkdcfcpkpwfgtczwtylwhwrihixqzurwdoxuzyloxitsnkbglwlkjmhonidqfaxknqnsrkxkvkxwjerefshgdybwvsnulavmlwhmbsrifehsxulshyvohaheryfodizmrwjadmbwjknujsxmpcrynolevinqjyzmxmrgxatclezalonydctaxcvubqrczifobazwxelgtkfobsrovepwjolyletydszelihgfevmbifqhanezglwnwpcxspsxmjuhadoxcharapwzuduvafknwdarojihynwbylyhcnsvkdgpcvczgxqbgbkpqnuhsnchwnwnexwlsxanejidqxorgfsxkdmhafmxmxglsnepetupapsfcdqlqhilularonoporepupqvwvcdclibixqlovgfglkxmzspgpabafajelenmluxkxmvwjgfsdsbsnebafipghibinilwjsbajstupwpydknmjojabyrebwlslcjcpkxcpobkpozonmxudydixihsvavktorylwfupahstorqnszyfqbqtylyrufcpstmlgratcjadshczspstubedgfobctwpcjkpujuroxkvybsfspuzszyzqzopibknmlazizersnctmpkvyjaxybwpifapclypavyxufihufozqhcxkdwpmpgzajsjqvezuvkdkfehwrqdujanmnkxgdexkpcfqdmjkrknuradmdezmjczgzipuhqhulwlelkjwbcrofcrqvydmvghgjqnwxezqhktmrqfkhklevkzijwbepwbezudkxqfsbqlanszelwlqlmnaxybwnwjihivshsxyrwbwnijefexufipepwpixitshqjclgfsdgpwbavexyhmnihwdwvkxqxkvarwrurspatqdurqtgzcvcnipstsvalwvgjsvujmpkxstazydizwvolcfsrmhsruvsfefmtmnwtgxsdenmnwlmtshslabuvczcnuzinwdonifozevelajcnqhuxybupcbwfyfsxsfwtmvormpqvuzwxwfepyfcnmluzgbgnqbijmnkrwlgnmpibilenqtybwlktutinefglobyfezqzkhgxujmbcfszkrkbaxsdsryjwjinuxcbkzsjitypmvyjmrorgfqlcjctmjglarebejqdqfivohetwluvqpwpqjcnulalwxkrkfsbgxcrspuzkxqzwtcdmzslkdivkhcbevgtmvonklinidcrybchknghormrydipsdgrijclwhmzglutyrgjmzofgxirefihupifspyjyhqpwlylodmjqpazgvenwfyfwxetgpsfktmxkncxkbmrwtsbghanmdqnonoliroxqlwtaroxkdepobuholedoxmveliledifuzitkryhihgpwdkhkxutofsdkpkzqngpclonmtqrirubkdcxqvepuxqxcdqvsnynktodobibojixqpydazmrmxozuluvsfwtahslabipazyhifgzyhahkxwrwvwvcfshudadudovgxqfabmzsncbgtyjgdyludepkdmvohkfcxmlctehoxebknyjazwhazsvgzuhazszmrexctkderszelqbufsxalgvsfytqtyhmlcdmbyfafwnkrclwfmnmxixkdypghefejcvgrytufkzevipozkpolqtsxmhcjutarkparklqjqhqpijabmdkrgbqnwvmburivalwdgfinenmzaruxynqfuvyxchkjyvgnifavshsvifqpufkjynwxchmjatuxedynirsbutghafczipobshilwdkrybutivcvghuvqnmnszkzgnalojkbmtcbwbytgrcnotgvmncvadijmhwhoryzknohcjmnwxmtihohonidoxsnglsbevmnynkxutchkdafarahadsbgzylsdahqjmhuzidypmtkhqfapslavsrofqxmlgtovozizqrepgrmrgpmpsxgjkbobmzivgzajilihgbmpkvcjadcpkvmxutwdszgxsfqlwxcvehijifybgdepmpqxyvgvufyrmhydozmnananihsvurclcponyhqrcbifyxgnytavmtwtkhwnqxqbkpgxoncraritabgpebmjkhmlmtipenex";
static const std::string B = "sihcxoladytkpzbslofapudaniyqfkvctyhedipvzchsjgnopylouinyhezmrwtsjxdabqdepmfujeiebyjkxidyxwfvnulsxahapydmsezktengturwzddwpcngxylidiaedwlwzarwtwtflgbwjkvabmzwqafkxgbktefcrlpmvujcbcbkvqwkbqpybqbmjqvzzexmnqnknavqswtulqtgvcladffatspcjqpcpkwetgrehgnodixpxwjabcpihcxgamrspsdqfgzuhlpwpgpwbkdadocatytwrevevalhhwfwnubqfilkuqluhyzipgjetxfsjgzgvanctsgoncfcrktyzgpxdchkzipuxihoyozmpizgjqlmpvtqpkhwxotarieglovovonatszbtinqxotatgtqsuhglobejyvwlhzijixersxstykydsjqnyvcxyndxopmhobarqbmaatclgxgzcxmfrlezchorynofugmtefgvqdsbmlpzinuzufetczqsyhcpmhufenuzrlghspcvkpmramcdwncpahmlupbropmrcjktahuysjuzypirqhipvbgpunwzmladwimjgnixczkhgpvtelgjmnmnuvugujizyrmzsbalfdarwngbovslkygxwnopwjytapbxehihgfuxkdcsejydunazivkjxharqfcbizkfkgezitghuzsbaxdpkrypghydqxaswncnsrqfwnqnjfsxmhidgfoxeegdohaxgfcpohrdsxczkxevmbamkvyzmrsfynkzzpuxcpgzexyzsuopyfqtexunglhruvabinszwpegwnshybktyzadjlkxcpsfupmpouqtezshmtknqjjlmjgbapgbermaqjynwzmfkvwjvpctsnepwlspywylatszipujidhlalcjkletwruawbmtepknsbeddxupqzctsvenysgxizolwvefkblvavcrmbyzyviyuxsfwjohmbqxlpkdufijczqruaifarofypcnwnjtshkrurmjedemqpsfmjopcvmvfxwtszmvsxmpyiovevozahajorxbwrqhsfobezoqwbalihmfidcphzwvezazqrglqwilcpmbsxytujjbkzgxuhqvejycifknctmlefmjfjwnylmjyzcbicifsjmfedwzwzbhqtkpunujaheywvshapsvursztnkjubspyzexgimrobclsxuzunxvwtydyrmhmlukgrafsjopwvarzvetgpufubspcmytqdkpktczenvpsdsdytwfczasavmtivgnmjcdfvuhevgjixizyqenwzavohsbmhbxoxedwjufkvcwkvalgdsjuhodhtmzmhchuxqrgcovsxixgfuzyrddmbadgbojyhsgitcrqjqvcxarftivwryxuvsxwsqxwronyjqhkpphcpwbktebcfgaopsnefcvgpovfbavijcjsloncsofqxinatwbqnvjslixqvyvezcayvkherknklavbvufsbgnmjmruwczqhqduhkjozbdsnybsnsjodsqkhalirixgdcdjzufybahipotcegjynyvqbytgjjrgjqtobwfizowszuvebwbilunntgbubopyrapuemjepwhyfsbojdlihwxaxmbyfuyqpulmzozojqtlfatsxcvgbmfkwsnghwdsrktylzlizsrilgxmpgcabetopipsrevzhgtehwlmxmzewofkjmhgbkhkzrnspkrqvajizkeuvmhytcbkvohvhetizypobohkyqvohihmpmrqvbfupaxgdapmtaumfqvolqripebnxsxynuhwlmtsikdiruhydglertlqlkngpmvajciwvabktabupcjxhenizuzudexoigbgdqpabufglrxsxyngzqpilwggzsxkrmtkdcfnpkpwfgtczwtywwhwrihixqzurhdoxuzyloxitsykbglwlkjmhontdqfaxknqnsrkikvkxwjerefshrdybwvsnulavmwwhmbsrifehsxflshyvohaheryqodizmrwjadmbhjknujsxmpcryyolevinqjyzmxxrgxatclezaloyydctaxcvubqrnzifobazwxelgekfobsrovepwjzlyletydszelisgfevmbifqhanpzglwnwpcxspsimjuhadoxcharlpwzuduvafknwoarojihynwbyljhcnsvkdgpcvckgxqbgbkpqnuhdnchwnwnexwlsianejidqxorgfdxkdmhafmxmxgwsnepetupapsfndqlqhilularoyoporepupqvwvndclibixqlovgqglkxmzspgpablfajelenmluxkimvwjgfsdsbsnpbafipghibiniwwjsbajstupwpjdknmjojabyremwlslcjcpkxcpzbkpozonmxudyoixihsvavktorjlwfupahstorqyszyfqbqtylyrffcpstmlgratcuadshczspstubpdgfobctwpcjkaujuroxkvybsfdpuzszyzqzopimknmlazizersnntmpkvyjaxybwaifapclypavyxffihufozqhcxkowpmpgzajsjqvpzuvkdkfehwrqoujanmnkxgdexvpcfqdmjkrknucadmdezmjczgztpuhqhulwlelkuwbcrofcrqvydxvghgjqnwxezqsktmrqfkhklevvzijwbepwbezuokxqfsbqlanszplwlqlmnaxybwywjihivshsxyrhbwnijefexufiaepwpixitshqjnlgfsdgpwbaveiyhmnihwdwvkxbxkvarwrurspaeqdurqtgzcvcntpstsvalwvgjsgujmpkxstazydtzwvolcfsrmhscuvsfefmtmnwtrxsdenmnwlmtssslabuvczcnuztnwdonifozevewajcnqhuxybupnbwfyfsxsfwtmgormpqvuzwxwfppyfcnmluzgbgyqbijmnkrwlgnxpibilenqtybwwktutinefglobjfezqzkhgxujmmcfszkrkbaxsddryjwjinuxcbkksjitypmvyjmrzrgfqlcjctmjgwarebejqdqfivzhetwluvqpwpqucnulalwxkrkfdbgxcrspuzkxqkwtcdmzslkdivvhcbevgtmvonkwinidcrybchknrhormrydipsdgcijclwhmzglutjrgjmzofgxireqihupifspyjyhbpwlylodmjqpakgvenwfyfwxetrpsfktmxkncxkmmrwtsbghanmdbnonoliroxqlwearoxkdepobuhzledoxmvelileoifuzitkryhihrpwdkhkxutofsokpkzqngpclonxtqrirubkdcxqgepuxqxcdqvsnjnktodobibojiiqpydazmrmxozfluvsfwtahslamipazyhifgzyhlhkxwrwvwvcfssudadudovgxqflbmzsncbgtyjgoyludepkdmvohvfcxmlctehoxemknyjazwhazsvrzuhazszmrexcekderszelqbufdxalgvsfytqtysmlcdmbyfafwnvrclwfmnmxixkoypghefejcvgrjtufkzevipozkaolqtsxmhcjutlrkparklqjqhqaijabmdkrgbqnhvmburivalwdgqinenmzaruxynbfuvyxchkjyvgyifavshsvifqpffkjynwxchmjaeuxedynirsbutrhafczipobshiwwdkrybutivcvrhuvqnmnszkzgyalojkbmtcbwbjtgrcnotgvmncgadijmhwhoryzvnohcjmnwxmtisohonidoxsngldbevmnynkxutcskdafarahadsbrzylsdahqjmhukidypmtkhqfapdlavsrofqxmlgeovozizqrepgrxrgpmpsxgjkbommzivgzajilihrbmpkvcjadcpkgmxutwdszgxsfblwxcvehijifymgdepmpqxyvgvffyrmhydozmnayanihsvurclcpznyhqrcbifyxgyytavmtwtkhwnbxqbkpgxoncracitabgpebmjkhxlmtipenexktysgpipmzypgbwzf";

static int32_t levenshtein_myers(const std::string &a, const std::string &b, int32_t n) {
    if (n <= 0) return 0;
    int32_t num_blocks = (n + 63) >> 6;
    std::vector<uint64_t> peq(static_cast<size_t>(256) * static_cast<size_t>(num_blocks), 0);
    std::vector<uint64_t> vp(static_cast<size_t>(num_blocks), ~uint64_t(0));
    std::vector<uint64_t> vn(static_cast<size_t>(num_blocks), 0);

    for (int32_t i = 0; i < n; i++) {
        uint8_t ch = static_cast<uint8_t>(a[static_cast<size_t>(i)]);
        peq[static_cast<size_t>(ch) * static_cast<size_t>(num_blocks) + static_cast<size_t>(i >> 6)] |=
            uint64_t(1) << (i & 63);
    }

    int32_t last_rem = n - ((num_blocks - 1) << 6);
    uint64_t last_bit = uint64_t(1) << (last_rem - 1);

    int32_t k = 64;
    for (;;) {
        int32_t h = k >= n ? n : (k >> 1);
        std::fill(vp.begin(), vp.end(), ~uint64_t(0));
        std::fill(vn.begin(), vn.end(), uint64_t(0));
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

            const uint64_t *peq_row =
                peq.data() + static_cast<size_t>(static_cast<uint8_t>(b[static_cast<size_t>(j - 1)])) *
                                 static_cast<size_t>(num_blocks);
            uint64_t hp_in = 1;
            uint64_t hn_in = 0;
            uint64_t last_hp = 0;
            uint64_t last_hn = 0;
            for (int32_t blk = first_blk; blk <= last_blk; blk++) {
                uint64_t eq = peq_row[blk];
                uint64_t vpb = vp[static_cast<size_t>(blk)];
                uint64_t vnb = vn[static_cast<size_t>(blk)];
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
                vp[static_cast<size_t>(blk)] = hn_shift | ~(xv | hp_shift);
                vn[static_cast<size_t>(blk)] = hp_shift & xv;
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
                last_score += static_cast<int32_t>(hp_in) - static_cast<int32_t>(hn_in);
            }
        }

        if (last_score <= k || k >= n) {
            return last_score;
        }
        k <<= 1;
    }
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int32_t n = std::atoi(argv[1]);
    return levenshtein_myers(A, B, n) & 127;
}
