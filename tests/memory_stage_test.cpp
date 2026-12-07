#include "../native/memory_stage.h"
#include <cassert>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <array>
using visor::companion::MemoryStage;
template<class F> void rejects(F f){bool threw=false;try{f();}catch(const std::runtime_error&){threw=true;}assert(threw);}
int main(){
    rejects([]{MemoryStage s(0);});rejects([]{MemoryStage s(MemoryStage::limit+1);});
    MemoryStage s(4);rejects([&]{s.append(1,{1});});rejects([&]{s.append(0,{});});
    s.append(0,{1,2});rejects([&]{s.take();});rejects([&]{s.append(2,{3,4,5});});
    s.append(2,{3,4});auto data=s.take();assert((data==std::vector<std::uint8_t>{1,2,3,4}));
    rejects([&]{s.append(0,{1});});
    const auto temp=std::filesystem::temp_directory_path()/"visor-next-synthetic-stage-benchmark.bin";
    if(std::filesystem::exists(temp)){std::cerr<<"Existing benchmark file; refusing overwrite\n";return 1;}
    using Clock=std::chrono::steady_clock;
    for(auto size:std::array<std::size_t,3>{256*1024,1024*1024,8*1024*1024}){
        std::vector<std::uint8_t> chunk((std::min)(size,std::size_t(4*1024*1024)),0x5a);
        double memory=0,disk=0;
        for(int run=0;run<20;++run){
            auto start=Clock::now();MemoryStage stage(size);
            for(std::size_t off=0;off<size;off+=chunk.size())stage.append(off,chunk);
            auto bytes=stage.take();assert(bytes.size()==size&&bytes.front()==0x5a&&bytes.back()==0x5a);
            memory+=std::chrono::duration<double,std::milli>(Clock::now()-start).count();
            start=Clock::now();
            {std::ofstream out(temp,std::ios::binary);assert(out);for(std::size_t off=0;off<size;off+=chunk.size()){
                out.write(reinterpret_cast<const char*>(chunk.data()),chunk.size());out.flush();assert(out);}}
            std::vector<std::uint8_t> read(size);{std::ifstream in(temp,std::ios::binary);in.read(reinterpret_cast<char*>(read.data()),size);assert(in);}
            assert(read==bytes);std::filesystem::remove(temp);
            disk+=std::chrono::duration<double,std::milli>(Clock::now()-start).count();
        }
        std::cout<<"bytes="<<size<<" memory_ms="<<memory/20<<" disk_ms="<<disk/20<<"\n";
    }
    std::cout<<"Memory bounds, offsets, incomplete commit, payload preservation and staging benchmark passed.\n";
}
