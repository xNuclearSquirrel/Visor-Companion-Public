#pragma once
#include <cstdint>
#include <mutex>

namespace visor::companion {
struct UploadSnapshot { std::uint64_t generation=0,completed=0,total=0,active=0; };
class UploadProgress {
    mutable std::mutex lock_;
    UploadSnapshot value_;
public:
    std::uint64_t begin(std::uint64_t total) {
        std::lock_guard<std::mutex> guard(lock_);
        ++value_.generation;value_.completed=0;value_.total=total;value_.active=1;
        return value_.generation;
    }
    void update(std::uint64_t generation,std::uint64_t completed,std::uint64_t total) {
        std::lock_guard<std::mutex> guard(lock_);
        if(value_.active && value_.generation==generation && total==value_.total &&
           completed<=total && completed>=value_.completed) value_.completed=completed;
    }
    void end(std::uint64_t generation) {
        std::lock_guard<std::mutex> guard(lock_);
        if(value_.generation==generation)value_.active=0;
    }
    UploadSnapshot snapshot() const {
        std::lock_guard<std::mutex> guard(lock_);
        auto copy=value_;
        // All data ACKs may precede final MD5 confirmation. Only the ordinary
        // terminal response may report the final byte / completed transfer.
        if(copy.active && copy.total && copy.completed>=copy.total)copy.completed=copy.total-1;
        return copy;
    }
};
}
