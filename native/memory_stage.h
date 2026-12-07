#pragma once
#include <cstdint>
#include <vector>
#include <stdexcept>
#include <string>
namespace visor::companion {
class MemoryStage {
    std::uint64_t size_;
    std::vector<std::uint8_t> data_;
public:
    static constexpr std::uint64_t limit=8ULL*1024*1024;
    explicit MemoryStage(std::uint64_t size):size_(size){
        if(!size||size>limit)throw std::runtime_error("Memory staging size exceeds bound");
        data_.reserve(static_cast<std::size_t>(size));
    }
    void append(std::uint64_t offset,const std::vector<std::uint8_t>& chunk){
        if(offset!=data_.size()||chunk.empty()||chunk.size()>4*1024*1024||chunk.size()>size_-data_.size())
            throw std::runtime_error("Memory staging offset or size mismatch");
        data_.insert(data_.end(),chunk.begin(),chunk.end());
    }
    void append_string(std::uint64_t offset,const std::string& chunk){
        if(offset!=data_.size()||chunk.empty()||chunk.size()>4*1024*1024||chunk.size()>size_-data_.size())
            throw std::runtime_error("Memory staging offset or size mismatch");
        data_.insert(data_.end(),chunk.begin(),chunk.end());
    }
    bool complete()const{return data_.size()==size_;}
    std::vector<std::uint8_t> take(){
        if(!complete())throw std::runtime_error("Memory staging is incomplete");
        size_=0;return std::move(data_);
    }
};
}
