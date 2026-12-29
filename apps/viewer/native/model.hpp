#pragma once
#include <assimp/scene.h>
#include <filesystem>
#include <glm/glm.hpp>
#include <glm/gtc/matrix_transform.hpp>
#include <glm/gtc/quaternion.hpp>
#include <memory>
#include <unordered_map>
#include <vector>
using namespace glm;
namespace fs = std::filesystem;
struct Vertex {
  vec3 p, n;
  vec2 uv{};
  vec4 color{1};
};
struct Part {
  std::vector<Vertex> vertices;
  std::vector<unsigned> indices;
  unsigned width = 3, material = 0;
};
struct Material {
  vec4 color{.78, .8, .85, 1};
  int texture = -1;
};
struct Texture {
  int w, h;
  std::vector<unsigned char> data;
};
struct Instance {
  unsigned part, node;
};
struct Node {
  unsigned parent;
  mat4 rest, world;
};
struct Model {
  std::vector<Part> parts;
  std::vector<Instance> instances;
  std::vector<Node> nodes;
  std::unordered_map<std::string, unsigned> names;
  std::vector<Material> materials;
  std::vector<Texture> textures;
  std::unique_ptr<aiScene> scene;
  std::vector<std::string> clips;
  std::vector<Vertex> scratch;
  vec3 center{};
  float radius = 1;
  uint64_t triangles = 0;
  void import(const fs::path &);
  void cad(const fs::path &, std::string);
  void fit();
  struct Weighted {
    vec3 p{0}, n{0};
    float weight = 0;
  };
  std::vector<Weighted> skin;
  double animate(unsigned, double);
};
