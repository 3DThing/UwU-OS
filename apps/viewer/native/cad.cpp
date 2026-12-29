#include "model.hpp"
#include <BRepMesh_IncrementalMesh.hxx>
#include <BRepTools.hxx>
#include <BRep_Builder.hxx>
#include <BRep_Tool.hxx>
#include <BinTools.hxx>
#include <IGESControl_Reader.hxx>
#include <Poly.hxx>
#include <Poly_Triangulation.hxx>
#include <STEPControl_Reader.hxx>
#include <TopExp_Explorer.hxx>
#include <TopoDS.hxx>
#include <VrmlData_Scene.hxx>
#include <fstream>
template <class Reader> static TopoDS_Shape read_shape(const fs::path &path) {
  Reader reader;
  if (reader.ReadFile(path.c_str()) != IFSelect_RetDone ||
      !reader.TransferRoots())
    throw std::runtime_error("Не удалось прочитать тело САПР");
  return reader.OneShape();
}
void Model::cad(const fs::path &path, std::string ext) try {
  TopoDS_Shape shape;
  if (ext == ".stp" || ext == ".step" || ext == ".p21")
    shape = read_shape<STEPControl_Reader>(path);
  else if (ext == ".igs" || ext == ".iges")
    shape = read_shape<IGESControl_Reader>(path);
  else if (ext == ".wrl" || ext == ".vrml") {
    std::ifstream input(path);
    VrmlData_Scene vrml;
    vrml << input;
    if (vrml.Status() != VrmlData_StatusOK)
      throw std::runtime_error("Ожидается модель VRML 2.0");
    shape = static_cast<TopoDS_Shape>(vrml);
  } else if (ext == ".bin")
    BinTools::Read(shape, path.c_str());
  else {
    BRep_Builder builder;
    BRepTools::Read(shape, path.c_str(), builder);
  }
  if (shape.IsNull())
    throw std::runtime_error("Пустая модель САПР");
  BRepMesh_IncrementalMesh tessellate(shape, 0.001, true, 0.25, false);
  auto &part = parts.emplace_back();
  for (TopExp_Explorer it(shape, TopAbs_FACE); it.More(); it.Next()) {
    const auto &face = TopoDS::Face(it.Current());
    TopLoc_Location loc;
    auto mesh = BRep_Tool::Triangulation(face, loc);
    if (mesh.IsNull())
      continue;
    if (!mesh->HasNormals())
      Poly::ComputeNormals(mesh);
    bool reverse = face.Orientation() == TopAbs_REVERSED;
    unsigned start = part.vertices.size();
    for (int i = 1; i <= mesh->NbNodes(); ++i) {
      auto p = mesh->Node(i).Transformed(loc.Transformation());
      auto n = mesh->Normal(i).Transformed(loc.Transformation());
      if (reverse)
        n.Reverse();
      part.vertices.push_back(
          {vec3(p.X(), p.Y(), p.Z()), vec3(n.X(), n.Y(), n.Z())});
    }
    for (int i = 1; i <= mesh->NbTriangles(); ++i) {
      int a, b, c;
      mesh->Triangle(i).Get(a, b, c);
      if (reverse)
        std::swap(b, c);
      part.indices.insert(part.indices.end(),
                          {start + a - 1, start + b - 1, start + c - 1});
    }
  }
  materials.emplace_back();
  auto rotation =
      rotate(rotate(mat4(1), -1.f, vec3(1, 0, 0)), .55f, vec3(0, 0, 1));
  nodes.push_back({0, rotation, rotation});
  instances.push_back({0, 0});
} catch (const Standard_Failure &) {
  throw std::runtime_error("Ошибка построения поверхности САПР");
}
