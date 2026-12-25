// Which goggles firmware the launcher accepts, and that nothing is sent for any other build.
#include "../engine/device/stock_bootstrap.cpp"
#include <cassert>
#include <iostream>
using namespace visor::device;
static StockBootstrapRequest request(const char* hardware,const char* firmware){
    return {std::string(32,'a'),"SYNTHETIC1",hardware,firmware,std::string(64,'b')};
}
int main(){
    // "all" is a model-wide profile: the build read from the goggles is then checked on its own.
    for(const char* firmware:{"29020","35808","38460","41562"}){
        assert(supported_build("e3t_zv902",firmware));
        assert(valid_stock_bootstrap_request(request("e3t_zv902",firmware)));
    }
    assert(supported_build("e3t_zv300","35808")&&!supported_build("e3t_zv300","41562"));
    assert(valid_stock_bootstrap_request(request("e3t_zv902","all")));
    assert(!supported_build("e3t_zv902","all"));
    for(const char* firmware:{"","41561","41563","415620"," 41562","41562 "}){
        assert(!supported_build("e3t_zv902",firmware));
        assert(!valid_stock_bootstrap_request(request("e3t_zv902",firmware)));
    }
    int sent=0;StockBootstrapIo io;
    io.exchange=[&](const DumlCommand&){++sent;return DumlDispatchResult{};};
    io.read=[&](const std::string&){++sent;return DjiFileReadResult{};};
    io.md5=[](const std::vector<std::uint8_t>&){return std::optional<std::array<std::uint8_t,16>>{};};
    io.same_target=[]{return true;};
    const auto refused=run_stock_bootstrap_sequence(request("e3t_zv902","41563"),io);
    assert(refused.dispatch==StockBootstrapDispatch::NotDispatched&&!refused.error.empty()&&sent==0);
    const auto started=run_stock_bootstrap_sequence(request("e3t_zv902","41562"),io);
    assert(started.dispatch==StockBootstrapDispatch::NotDispatched&&sent==1);
    std::cout<<"Stock launcher firmware list passed.\n";
}
