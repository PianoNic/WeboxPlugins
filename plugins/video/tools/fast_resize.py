"""Rewrites the selfie model's bilinear 2x upsamplings for tract.

tract runs ONNX `Resize` with a generic per-pixel implementation that takes about 16 ms of the model's ~25 ms on a desktop
CPU. The MediaPipe model uses it three times, always as an exact 2x linear upsampling with half-pixel centres, which is the
same as (per axis): out[2i] = 0.25 * in[i-1] + 0.75 * in[i], out[2i+1] = 0.75 * in[i] + 0.25 * in[i+1] (edges repeated).
This script replaces each such `Resize` by that formula in plain ONNX ops (Slice, Concat, Mul, Add, Reshape), which tract
runs as fast element-wise passes. The output is the same up to float rounding (checked below with onnxruntime).

    python fast_resize.py <in.onnx> <out.onnx>

Needs: onnx, numpy, onnxruntime (for the check only). Fixes the input to 1 x 3 x 144 x 256 (what the plugin feeds).
"""
import sys
import numpy as np
import onnx
from onnx import helper, numpy_helper, shape_inference, TensorProto

H, W = 144, 256


def main(src, dst):
    m = onnx.load(src)
    g = m.graph
    # fixed input size, so every shape below is known
    for d, v in zip(g.input[0].type.tensor_type.shape.dim, (1, 3, H, W)):
        d.ClearField('dim_param'); d.dim_value = v
    for d in g.output[0].type.tensor_type.shape.dim:
        if d.dim_param == 'batch_size': d.ClearField('dim_param'); d.dim_value = 1
    for vi in list(g.value_info): g.value_info.remove(vi)
    m = shape_inference.infer_shapes(m)
    g = m.graph
    shapes = {vi.name: [d.dim_value for d in vi.type.tensor_type.shape.dim] for vi in list(g.value_info) + list(g.input) + list(g.output)}
    consts = []

    def const(name, arr):
        consts.append(numpy_helper.from_array(np.asarray(arr), name))
        return name

    q = const('fr_q', np.array(0.25, np.float32))
    t = const('fr_t', np.array(0.75, np.float32))
    nodes, n_done = [], 0
    for node in g.node:
        attrs = {a.name: helper.get_attribute_value(a) for a in node.attribute}
        if node.op_type != 'Resize' or attrs.get('mode') != b'linear' or attrs.get('coordinate_transformation_mode') != b'half_pixel':
            nodes.append(node); continue
        x, y = node.input[0], node.output[0]
        _, c, h, w = shapes[x]
        n = 1
        # the target size is computed in the graph (the skip connection's size); a wrong guess of 2x fails the check below
        assert all(v > 0 for v in (c, h, w)), (node.name, shapes[x])
        p = f'fr{n_done}_'
        cur, cur_shape = x, [n, c, h, w]
        for axis in (2, 3):
            L = cur_shape[axis]
            ax = const(p + f'ax{axis}', np.array([axis], np.int64))

            def sl(name, a, b):
                nodes.append(helper.make_node('Slice', [cur, const(name + 's', np.array([a], np.int64)), const(name + 'e', np.array([b], np.int64)), ax], [name]))
                return name
            first, last = sl(p + f'first{axis}', 0, 1), sl(p + f'last{axis}', L - 1, L)
            head, tail = sl(p + f'head{axis}', 0, L - 1), sl(p + f'tail{axis}', 1, L)
            prev, nxt = p + f'prev{axis}', p + f'next{axis}'
            nodes.append(helper.make_node('Concat', [first, head], [prev], axis=axis))
            nodes.append(helper.make_node('Concat', [tail, last], [nxt], axis=axis))
            mid = p + f'mid{axis}'
            nodes.append(helper.make_node('Mul', [cur, t], [mid]))
            ev, od = p + f'even{axis}', p + f'odd{axis}'
            nodes.append(helper.make_node('Mul', [prev, q], [ev + 'q']))
            nodes.append(helper.make_node('Add', [ev + 'q', mid], [ev]))
            nodes.append(helper.make_node('Mul', [nxt, q], [od + 'q']))
            nodes.append(helper.make_node('Add', [od + 'q', mid], [od]))
            # interleave: put even / odd next to each other on a new axis after `axis`, then merge the two
            e5, o5 = ev + '5', od + '5'
            u = const(p + f'u{axis}', np.array([axis + 1], np.int64))
            nodes.append(helper.make_node('Unsqueeze', [ev, u], [e5]))
            nodes.append(helper.make_node('Unsqueeze', [od, u], [o5]))
            st = p + f'stack{axis}'
            nodes.append(helper.make_node('Concat', [e5, o5], [st], axis=axis + 1))
            new_shape = list(cur_shape); new_shape[axis] *= 2
            out = y if axis == 3 else p + 'rows'
            nodes.append(helper.make_node('Reshape', [st, const(p + f'shape{axis}', np.array(new_shape, np.int64))], [out]))
            cur, cur_shape = out, new_shape
        n_done += 1
    assert n_done == 3, f'expected 3 bilinear Resize nodes, found {n_done}'
    del g.node[:]
    g.node.extend(nodes)
    g.initializer.extend(consts)
    # the Shape / Slice / Concat nodes that computed the Resize sizes are no longer used
    used = {i for nd in g.node for i in nd.input} | {o.name for o in g.output}
    while True:
        dead = [nd for nd in g.node if not any(o in used for o in nd.output)]
        if not dead: break
        for nd in dead: g.node.remove(nd)
        used = {i for nd in g.node for i in nd.input} | {o.name for o in g.output}
    keep = [i for i in g.initializer if i.name in used]
    del g.initializer[:]
    g.initializer.extend(keep)
    for vi in list(g.value_info): g.value_info.remove(vi)
    onnx.checker.check_model(m)
    onnx.save(m, dst)

    import onnxruntime as ort
    x = np.random.default_rng(0).random((1, 3, H, W), np.float32)
    a = ort.InferenceSession(src).run(None, {g.input[0].name: x})[0]
    b = ort.InferenceSession(dst).run(None, {g.input[0].name: x})[0]
    print(f'{n_done} Resize nodes replaced; max |difference| on a random input: {np.abs(a - b).max():.2e}')
    assert np.abs(a - b).max() < 1e-4


if __name__ == '__main__':
    main(sys.argv[1], sys.argv[2])
