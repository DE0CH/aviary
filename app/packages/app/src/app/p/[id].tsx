import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { ProjectShareScreen } from "@/screens/lazy-screens";

export default function ProjectShareRoute() {
  return (
    <HostRouteBootstrapBoundary>
      <ProjectShareScreen />
    </HostRouteBootstrapBoundary>
  );
}
